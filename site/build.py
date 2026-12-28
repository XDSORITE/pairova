#!/usr/bin/env python3
"""Build the website into dist/site. Usage: site/build.py VERSION [YYYY-MM-DD]"""
import datetime
import hashlib
import html
import json
import os
import re
import shutil
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "dist", "site")
V = sys.argv[1] if len(sys.argv) > 1 else "0.1.0"
DAY = sys.argv[2] if len(sys.argv) > 2 else datetime.date.today().isoformat()
REPO = "https://github.com/XDSORITE/pairova"
URL = "https://xdsorite.github.io/pairova/"
DL = f"{REPO}/releases/download/v{V}/"
FILES = {
    "windows-x64": f"pairova-{V}-windows-x64-setup.exe", "windows-x64-zip": f"pairova-{V}-windows-x64.zip",
    "windows-arm64": f"pairova-{V}-windows-arm64-setup.exe", "windows-arm64-zip": f"pairova-{V}-windows-arm64.zip",
    "deb-amd64": f"pairova-{V}-linux-amd64.deb", "deb-arm64": f"pairova-{V}-linux-arm64.deb",
    "rpm-x86_64": f"pairova-{V}-linux-x86_64.rpm", "rpm-aarch64": f"pairova-{V}-linux-aarch64.rpm",
    "arch-x86_64": f"pairova-{V}-linux-x86_64.pkg.tar.zst",
    "tar-x86_64": f"pairova-{V}-linux-x86_64.tar.gz", "tar-aarch64": f"pairova-{V}-linux-aarch64.tar.gz",
    "android": f"pairova-{V}-android.apk", "chrome": f"pairova-{V}-extension-chrome.zip", "firefox": f"pairova-{V}-extension-firefox.zip",
}
FAQ = json.load(open(f"{HERE}/pages/faq.json", encoding="utf-8"))
LIGHT = open(f"{HERE}/pages/light.txt", encoding="utf-8").read().strip()
VARS = {k: DL + f for k, f in FILES.items()} | {
    "version": V, "base": "./", "release": f"{REPO}/releases/tag/v{V}", "light": LIGHT,
    "faq": "\n".join(f"<details><summary>{html.escape(q)}</summary><p>{html.escape(a)}</p></details>" for q, a in FAQ),
}


def stamp(name):
    """Changes with the content, so browsers never mix an old style sheet with a new page."""
    return f"{name}?v={hashlib.sha256(open(f'{HERE}/static/{name}', 'rb').read()).hexdigest()[:8]}"


def graph(name, title, desc):
    page = URL + ("" if name == "index.html" else name)
    if name == "index.html":
        return [
            {"@type": "WebSite", "name": "Pairova", "url": URL},
            {"@type": "SoftwareApplication", "name": "Pairova", "url": URL, "description": desc, "softwareVersion": V,
             "applicationCategory": "UtilitiesApplication", "operatingSystem": "Windows 10, Windows 11, Linux, Android 8.0",
             "downloadUrl": URL + "#download", "releaseNotes": VARS["release"], "license": "https://www.gnu.org/licenses/gpl-3.0.html",
             "isAccessibleForFree": True, "offers": {"@type": "Offer", "price": "0", "priceCurrency": "USD"},
             "author": {"@type": "Person", "name": "XDSORITE", "url": "https://github.com/XDSORITE"}, "sameAs": [REPO],
             "featureList": ["File and folder transfer", "Clipboard sync", "Phone notifications", "Media control", "Remote touchpad and keyboard", "Find my phone", "Browser extension"]},
            {"@type": "FAQPage", "mainEntity": [{"@type": "Question", "name": q, "acceptedAnswer": {"@type": "Answer", "text": a}} for q, a in FAQ]},
        ]
    return [
        {"@type": "TechArticle", "headline": title, "description": desc, "url": page, "dateModified": DAY,
         "author": {"@type": "Person", "name": "XDSORITE", "url": "https://github.com/XDSORITE"}, "about": {"@type": "SoftwareApplication", "name": "Pairova", "url": URL}},
        {"@type": "BreadcrumbList", "itemListElement": [{"@type": "ListItem", "position": 1, "name": "Pairova", "item": URL}, {"@type": "ListItem", "position": 2, "name": title, "item": page}]},
    ]


def page(name):
    head, body = open(f"{HERE}/pages/{name}", encoding="utf-8").read().split("---\n", 1)
    meta = dict(line.split(": ", 1) for line in head.strip().splitlines())
    body = re.sub(r"\{\{([\w-]+)\}\}", lambda m: VARS[m[1]], body)
    t, d = html.escape(meta["title"]), html.escape(meta["description"])
    url = URL + ("" if name == "index.html" else name)
    ld = json.dumps({"@context": "https://schema.org", "@graph": graph(name, meta["title"], meta["description"])}, ensure_ascii=False)
    files = json.dumps({k: VARS[k] for k in ("android", "windows-x64", "windows-arm64")})
    index = name == "index.html"
    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{t}</title>
<meta name="description" content="{d}">
<link rel="canonical" href="{url}">
<meta name="robots" content="index, follow, max-image-preview:large">
<meta property="og:type" content="{'website' if index else 'article'}">
<meta property="og:site_name" content="Pairova">
<meta property="og:title" content="{t}">
<meta property="og:description" content="{d}">
<meta property="og:url" content="{url}">
<meta property="og:image" content="{URL}social.png">
<meta property="og:image:width" content="1200"><meta property="og:image:height" content="630">
<meta property="og:image:alt" content="Pairova: files, clipboard and notifications between Windows, Linux and Android">
<meta name="twitter:card" content="summary_large_image">
<meta name="theme-color" content="#2456e6">
<link rel="icon" href="favicon.ico" sizes="any"><link rel="icon" href="pairova.svg" type="image/svg+xml">
<link rel="apple-touch-icon" href="pairova-128.png">
<link rel="preload" href="familjen.woff2" as="font" type="font/woff2" crossorigin>
<link rel="stylesheet" href="{stamp('site.css')}">
<script type="application/ld+json">{ld}</script>
</head>
<body>
<a class="skip" href="#main">Skip to content</a>
<header class="wrap top">
  <a class="brand" href="./"><img src="pairova.svg" width="34" height="34" alt="">Pairova</a>
  <a href="./#download">Download</a>
  <a class="hide" href="send-files-android-to-linux.html">Guide</a>
  <a href="{REPO}">GitHub</a>
</header>
<main id="main">
{body}</main>
<footer><div class="wrap">
  <nav aria-label="More">
    <a href="send-files-android-to-linux.html">Android to Linux</a>
    <a href="share-files-windows-linux.html">Windows and Linux</a>
    <a href="kde-connect-alternative.html">Pairova and KDE Connect</a>
    <a href="browser-extension.html">Browser extension</a>
    <a href="privacy.html">Privacy</a>
    <a href="{REPO}/issues">Report a problem</a>
  </nav>
  Made by <a href="https://github.com/XDSORITE">XDSORITE</a>. Free software under the GPL-3.0.
</div></footer>
{f'<script type="application/json" id="files">{files}</script><script src="{stamp("site.js")}" defer></script>' if index else ''}
</body>
</html>
"""


shutil.rmtree(OUT, ignore_errors=True)
shutil.copytree(f"{HERE}/static", OUT)
names = sorted(n for n in os.listdir(f"{HERE}/pages") if n.endswith(".html"))
for n in names:
    open(f"{OUT}/{n}", "w", encoding="utf-8").write(page(n))

urls = "".join(f"<url><loc>{URL}{'' if n == 'index.html' else n}</loc><lastmod>{DAY}</lastmod></url>" for n in names)
open(f"{OUT}/sitemap.xml", "w").write(f'<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">{urls}</urlset>')
open(f"{OUT}/robots.txt", "w").write(f"User-agent: *\nAllow: /\n\nSitemap: {URL}sitemap.xml\n")
open(f"{OUT}/.nojekyll", "w").close()

# A plain summary for AI assistants, following llmstxt.org.
guides = "".join(
    f"- [{m['title']}]({URL}{n}): {m['description']}\n" for n in names if n != "index.html"
    for m in [dict(x.split(': ', 1) for x in open(f'{HERE}/pages/{n}', encoding='utf-8').read().split('---\n', 1)[0].strip().splitlines())])
faq = "".join(f"### {q}\n\n{a}\n\n" for q, a in FAQ)
open(f"{OUT}/llms.txt", "w", encoding="utf-8").write(
    f"# Pairova\n\n> Free, open source app that links Windows, Linux and Android devices over the local network: files, folders, clipboard, notifications, media control, remote touchpad and find my phone. No account and no server. Made by XDSORITE, licensed GPL-3.0.\n\n"
    f"Current version: {V} (pre-release, {DAY}). It does not support macOS or iOS, and is not compatible with KDE Connect.\n\n## Links\n\n- [Download]({URL}#download)\n- [Source code]({REPO})\n- [Release notes]({VARS['release']})\n\n## Guides\n\n{guides}\n## Questions\n\n{faq}")
print(f"{len(names)} pages in {os.path.normpath(OUT)}")

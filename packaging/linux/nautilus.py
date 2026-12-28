"""Adds "Send with Pairova" to the GNOME Files right-click menu."""
import json
import os
import subprocess

from gi.repository import GObject, Nautilus

CONFIG = os.path.join(os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config"), "pairova", "pairova.json")


class PairovaMenu(GObject.GObject, Nautilus.MenuProvider):
    _stamp = None
    _devices = []

    def _load(self):
        try:
            stamp = os.stat(CONFIG).st_mtime_ns
            if stamp != self._stamp:
                with open(CONFIG, encoding="utf-8") as f:
                    data = json.load(f)
                on = data.get("settings", {}).get("file_menu", True)
                self._devices = [(i, d["name"]) for i, d in data.get("paired", {}).items()] if on else []
                self._stamp = stamp
        except (OSError, ValueError, KeyError):
            self._devices = []
        return self._devices

    def get_file_items(self, *args):
        paths = [f.get_location().get_path() for f in args[-1]]
        if not paths or None in paths:
            return []
        devices = self._load()
        if not devices:
            return []
        if len(devices) == 1:
            ident, name = devices[0]
            return [self._item(ident, f"Send to {name}", paths)]
        root = Nautilus.MenuItem(name="Pairova::root", label="Send with Pairova")
        menu = Nautilus.Menu()
        root.set_submenu(menu)
        for ident, name in devices:
            menu.append_item(self._item(ident, name, paths))
        return [root]

    def _item(self, ident, label, paths):
        item = Nautilus.MenuItem(name=f"Pairova::{ident}", label=label)
        item.connect("activate", lambda *_: subprocess.Popen(["pairova", "send", "--to", ident, *paths]))
        return item

#!/bin/sh
# Refresh icon and menu caches where the tools exist. Never fail an install over it.
for c in "gtk-update-icon-cache -qf /usr/share/icons/hicolor" "update-desktop-database -q"; do
  command -v "${c%% *}" >/dev/null 2>&1 && $c || true
done
exit 0

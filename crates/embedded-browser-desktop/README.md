# eb-desktop

A web browser built from embedded-browser, the engine that renders pages on ESP32 touch
panels in a few MB of RAM (Stylo, Taffy and Parley through Blitz; QuickJS-ng for scripts).
Design and figures: docs/desktop.md in https://github.com/lhns/embedded-browser.

    eb-desktop [url-or-file] [flags]      (eb-desktop --help lists the flags)

Keys: Ctrl+L, Alt+D or F6 address bar; Alt+Left and Alt+Right back and forward (the mouse's
side buttons too); F5 or Ctrl+R reload; Escape stop, or leave the address bar; Ctrl+V paste;
Ctrl+W or Ctrl+Q quit; arrows, Page Up/Down, Space, Home and End scroll.

What it keeps on disk (the HTTP cache, compiled scripts, cookies, localStorage): Windows
`%LOCALAPPDATA%\embedded-browser`, Linux `~/.cache/embedded-browser` (`$XDG_CACHE_HOME`).
One window at a time uses it; a second one started meanwhile keeps its cache in RAM.

Linux needs an X11 server (libX11, libXcursor, libXrandr, libXi, libxkbcommon-x11) or a
Wayland compositor (libwayland-client, libxkbcommon), loaded at start; glibc 2.35 or newer.
Paste uses `wl-paste`, `xclip` or `xsel` if one is installed.

Not there yet: tabs, text selection and copy from pages, mouse hover, sharp text at
fractional HiDPI scales, fonts beyond Latin, Greek and Cyrillic (Noto Sans is built in).

Licence: MIT OR Apache-2.0.

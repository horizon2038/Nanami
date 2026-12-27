# Honoka fullscreen

The button immediately left of Close maximizes the window while keeping the
desktop menu, title bar, and borders visible. Click its restore icon to recover
the previous position and size.

Press **F11** to toggle the focused window between fullscreen and its previous
position and size. Fullscreen hides the title bar, borders, and desktop menu.
F11 key repeats do not repeatedly toggle the window. Press F11 again to leave.
Entering fullscreen from a maximized window returns to maximized mode on exit.

Native clients receive a resize event and acknowledge it with a matching
surface. Alter/Linux keeps its framebuffer mode, stride and mappings across
resizes. Honoka limits that mode to the physical screen dimensions. Window
decorations reduce only the visible area while the window is decorated.

For a 1920×1080 display, start the Debian desktop with
`negoto run -b /alter/linux/debian-desktop --resolution 1920x1080 x` and
press **F11**. Xorg gets all 1920 columns and 1080 rows from startup.
F11 reveals the entire image, including the last row. A smaller guest
mode retains black padding outside its image in fullscreen.

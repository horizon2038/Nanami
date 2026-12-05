# Honoka fullscreen

The button immediately left of Close maximizes the window while keeping the
desktop menu, title bar, and borders visible. Click its restore icon to recover
the previous position and size.

Press **F11** to toggle the focused window between fullscreen and its previous
position and size. Fullscreen hides the title bar, borders, and desktop menu.
F11 key repeats do not repeatedly toggle the window. Press F11 again to leave.
Entering fullscreen from a maximized window returns to maximized mode on exit.

Native clients receive the existing resize event and acknowledge it with a
matching surface. Fixed-resolution Linux framebuffers retain their backing,
stride, and mapping; fullscreen expands their viewport, leaving unused space
black. It does not silently change the guest's framebuffer resolution.
Select the desired guest resolution with `negoto --resolution WIDTHxHEIGHT`
when creating the container.

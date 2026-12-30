# Third-party userspaces

Each directory builds a guest root filesystem for Alter/Linux.

- [Tiny Core Linux](tinycore/README.md) includes a console and a nested
  Xfbdev/FLWM/aterm desktop.
- [Debian trixie](debian/README.md) includes a console and Xfce on one
  amd64 disk. The browser profile includes a
  [DRI3 modesetting driver](debian/xorg.toml) for Debian's X server.

The [Nanami components](../nanami/servers/README.md#graphics-dependencies)
own the hardware drivers, renderer, native client and ABI workers.
Keep downloaded archives, source trees and disk images in build output directories.

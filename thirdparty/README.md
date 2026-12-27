# Third-party userspaces

Keep reproducible acquisition/build recipes here. Downloaded archives, unpacked
trees and boot disks are local build outputs, not vendored source changes.

- [Tiny Core Linux on Alter/Linux](tinycore/README.md): pinned x86_64 Tiny Core
  userspace with explicit console and nested Xfbdev/FLWM/aterm desktop profiles.
- [Debian trixie on Alter/Linux](debian/README.md): mmdebstrap-based amd64
  rootfs with console, Xfce, VirtGPU and framebuffer profiles.
- [Mesa Intel](mesa-intel/README.md) builds the private driver libraries.
  Nanami's [Intel adapter](../nanami/servers/core-services/intel-graphics-server/mesa)
  runs inside the graphics server.
- [Mesa Venus](venus/README.md) builds the guest ICD and the renderer.
  The [native client](../nanami/servers/libs/nanami-venus/native) belongs
  to the Nanami Venus library.
- [WebGPU](webgpu/README.md) pins the Linux dependencies. Its Rust sources
  and the optional software renderer live in [Alter/Linux workers](../nanami/servers/apps/alter/linux/workers).
- [Xorg](xorg/build.sh) applies the DRI3 integration to Xorg's modesetting driver.

Keep the code that implements Nanami services and guest ABIs with the
owning servers. Host tools, package profiles and changes applied directly
to upstream sources live with their build recipes here.

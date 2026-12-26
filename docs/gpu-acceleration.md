# GPU acceleration implementation log

Work starts at v0.11.2 (`dc9183df`) on `feature/gpu-acceleration`.
[Requirements and phase checklist](gpu-acceleration-draft.md) apply throughout.
[GPU v1](gpu.md) and [Alter Linux KMS](../tests/alter-linux/drm.md) describe
the compatibility surface. Track test results by execution environment.

## Integration plan

1. Preserve Alpha's named `display_service` selection and existing 2D protocol.
   Add versioned display discovery, image retention, transaction validation and
   presentation to fb-server, virtio-gpu-server and intel-graphics-server.
   Move Honoka's screen canvas to that path when advertised. Compare sparse
   damage against legacy presentation at SMP 1 and 4.
2. Use owner-authenticated sessions for graphics resources. Check generations,
   transfer rights, ranges, quotas and reference lifetimes for mappings,
   submissions and scanout. Track render, present and release separately.
   Keep packet validation in userland and isolate per-session queues.
3. Validate Venus and Lavapipe against a native Linux reference. Reuse Mesa
   encoding and virglrenderer decoding. Verify shared rings, notifications,
   host-visible memory and offscreen draw/compute before presenting to Honoka.
4. Connect the common resource layer to Alter's DRM file descriptions.
   Add GEM/PRIME, syncobj, VirtGPU, discovery, virtual atomic KMS and test
   unmodified Linux Venus, Zink, EGL, GBM, DRI3, Present and Xfce.
5. Extend Intel hardware support from BCS to RCS with protected address spaces,
   engine lifecycle, interrupts and Mesa integration. Gate hardware claims on
   live execution, rendered pixels and driver identity.
6. Implement native Vulkan WSI and compositor ownership, WebGPU, additional
   Intel generations, FreeBSD adapters and native display features. Repeat
   functional, fault, scalability and regression checks against section 19.

## Initial inspection and evidence, 2026-12-26

* `nanami-gpu::Service` already validates owner PID, layout, damage and quotas.
  CREATE allocates shared pages through Alpha. FILL/COPY/PRESENT are synchronous.
  Honoka's primary and scratch canvases can use them. The compositor also has
  a CPU-only shared framebuffer path. Intel uses GGTT, PPGTT and Execlists for
  Gen9 **blitter** work. The VirtIO queue supplies fenced 2D transfers. Neither
  proves a Vulkan render device. Alter/Linux exposes a virtual card, sparse
  RAM files and software page flip events. Its presentation copies to Honoka.
* Baseline host suites passed 128 tests in gpu, gpu-blt, virtio-gpu, linux-drm,
  drm-damage-queue, honoka-motion, honoka-events and graphics-profile.
* On the Linux host, Mesa 26.0.8 Lavapipe with LLVM 21.1.8 enumerated as a CPU
  device with Vulkan 1.4.335. With `virgl_test_server --venus --no-virgl`
  using this ICD, `VN_DEBUG=vtest` and the virtio ICD, vulkaninfo enumerated
  Venus over llvmpipe, CPU, Vulkan 1.2.0. This tests Linux vtest discovery only.
  KVM is available outside the sandbox. No /dev/dri node is exposed.
* [Mesa Venus](https://docs.mesa3d.org/drivers/venus.html) requires Vulkan
  1.1 and external memory FD support on Linux. The documented mapping assumptions
  also require an actual export and mapping test per driver. Verify HasVK
  separately. The [Zink requirements](https://docs.mesa3d.org/drivers/zink.html)
  depend on the GL feature level. Guest and native library porting, FreeBSD,
  Intel hardware and all end-to-end rendering gates remain open.

Keep disposable runs in out/graphics, retaining only the current and previous
attempt. Preserve findings here before rotation. No A9N kernel changes.

# Offscreen graphics reference

The fixture exercises Vulkan 1.2 driver discovery, graphics and compute
pipelines, host-visible coherent memory and fence completion. It clears a
256×256 image red, draws a green triangle, copies the image to a storage buffer
and XORs each pixel with its index in a compute shader. The host checks every
pixel except the diagonal edge, including both colors. Clearing the mapping
before each submission prevents a skipped frame from passing on stale data.

Build with a C11 compiler, Vulkan headers, the Vulkan loader and glslangValidator.
The shaders are compiled during the build and embedded as SPIR-V. For the Linux
software comparison, install Mesa Lavapipe, the Mesa virtio ICD and
virgl_test_server with Venus. The ICD names can vary by distribution.

```sh
sh tests/graphics/build.sh out/graphics
sh tests/graphics/linux-reference.sh out/graphics/vk-check \
  /usr/share/vulkan/icd.d/lvp_icd.json /usr/share/vulkan/icd.d/virtio_icd.json
```

Run once in each CPU configuration. Set LP_NUM_THREADS to the number of
available vCPUs to reproduce the Linux VM runs. The reference machine used
an unmodified Ubuntu 7.0.0-56 generic kernel with CONFIG_UDMABUF=y, a RAM
root containing the loader, both ICDs and their shared library dependencies,
virgl_test_server, virgl_render_server, BusyBox and the test. The caller
needs access to /dev/udmabuf on this Mesa build. Without it llvmpipe only
supports DMA-BUF import and can export an opaque Vulkan FD. virglrenderer
1.2.0's vtest host blob transport accepts DMA-BUF or SHM. In this configuration
vulkaninfo can enumerate Venus even when a real draw fails on blob export.
See [Mesa Venus requirements](https://docs.mesa3d.org/drivers/venus.html).

The test also accepts `intel` and `venus-intel` to require an Intel integrated
device with the expected driver ID. The device type, vendor, driver and PCI ID
are logged. For hardware sign-off independently verify the renderer process,
the actual PCI device and driver execution. A virtual device name by itself
does not prove physical execution.

Initialization includes instance creation through device and queue acquisition.
Each process submits the same command buffer once for warmup and 64 times for
measurement, with one frame in flight. Report submit and fence wall times
separately. Pixel checks, command recording and pipeline creation are excluded.
An asynchronous submit can move most of the cost into the fence wait. These
figures do not measure pure serialization time or sustained frame throughput.

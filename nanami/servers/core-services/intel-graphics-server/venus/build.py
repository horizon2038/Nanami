#!/usr/bin/env python3
"""Build the private, event-driven Venus endpoint from virglrenderer 1.3.0."""
import argparse
import concurrent.futures
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
DIGEST = "088040d130eaa0458a978fe7867fbfb1fcf1fdff52bf3b27a00658828bc4189f"
EXPORTS = ["nn_vkr_" + name for name in
           "caps create destroy submit fence defer poll attach detach map unmap share_types".split()]


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def splice(src, start, end, replacement=""):
    if src.count(start) != 1:
        raise ValueError(f"unexpected virglrenderer source at {start!r}")
    first = src.index(start)
    last = src.index(end, first + len(start))
    return src[:first] + replacement + src[last:]


def body(src, name, code):
    head = "\n" + name + "("
    if src.count(head) != 1:
        raise ValueError(f"unexpected virglrenderer definition of {name}")
    start = src.index("\n{\n", src.index(head)) + 3
    end = src.index("\n}\n", start)
    return src[:start] + code + src[end:]


def once(src, text, replacement):
    if src.count(text) != 1:
        raise ValueError(f"unexpected virglrenderer source at {text!r}")
    return src.replace(text, replacement)


def sync_resources(src):
    marker = "static void\nvkr_dispatch_vkCreateFence("
    src = once(src, marker, '#include "sync-resource.inc"\n\n' + marker)
    for name in ("Fence", "Semaphore"):
        binary = "true" if name == "Semaphore" else "false"
        src = body(src, "vkr_dispatch_vkCreate" + name, f"""   if (!nn_prepare_sync(args->pCreateInfo->pNext, {binary})) {{
      args->ret = VK_ERROR_INVALID_EXTERNAL_HANDLE;
      return;
   }}
   vkr_{name.lower()}_create_and_add(dispatch->data, args);""")
    for operation, consume in (
        ("ResetFence", "nn_consume_fence(args->device, args->fence)"),
        ("WaitSemaphore", "nn_consume_semaphore(args->device, args->semaphore)"),
    ):
        name = "vk" + operation + "ResourceMESA"
        src = body(src, "vkr_dispatch_" + name, f"""   vn_replace_{name}_args_handle(args);
   if ({consume} != VK_SUCCESS)
      vkr_context_set_fatal(dispatch->data);""")
    return body(src, "vkr_dispatch_vkImportSemaphoreResourceMESA", """   vn_replace_vkImportSemaphoreResourceMESA_args_handle(args);
   const VkImportSemaphoreResourceInfoMESA *info = args->pImportSemaphoreResourceInfo;
   if (info->resourceId || nn_import_ready_semaphore(args->device, info->semaphore) != VK_SUCCESS)
      vkr_context_set_fatal(dispatch->data);""")


def adapt(name, src, native=False):
    if name == "vkr_common.c":
        return once(src, 'virgl_prefixed_logv("vkr", VIRGL_LOG_LEVEL_INFO, fmt, va);',
                    'vfprintf(stderr, fmt, va); fputc(10, stderr);')
    if name == "vkr_ring.c":
        src = splice(src, "static uint64_t\nvkr_ring_now", "static bool\nvkr_ring_submit_cmd")
        src = splice(src, "static int\nvkr_ring_thread", "bool\nvkr_ring_write_extra",
                     '#include "ring.inc"\n\n')
        src = body(src, "vkr_ring_submit_virtqueue_seqno", "   ring->virtqueue_seqno = seqno;")
        return body(src, "vkr_ring_wait_virtqueue_seqno",
                    "   return ring->started && ring->virtqueue_seqno >= seqno;")
    if name == "vkr_transport.c":
        # Service a monitor with ALIVE on each kick. There are no asynchronous
        # workers which would require a periodic timer or a polling thread.
        return splice(src, "      /* Start the ring monitoring thread", "      ring->monitor = true;")
    if name == "vkr_context.h":
        marker = "   struct vkr_queue *sync_queues[64];"
        return once(src, marker, marker + "\n   uint32_t nn_pending, nn_ok, nn_error;")
    if name == "vkr_context.c":
        src = body(src, "vkr_context_free_resource", "   free(entry->data);")
        src = splice(src, "static bool\nvkr_context_import_resource_from_shm",
                     "void\nvkr_context_destroy_resource")
        src = splice(src, "static struct timespec\ntimespec_add", "void\nvkr_context_destroy(")
        src = once(src, "   if (ctx->ring_monitor.started)\n      vkr_context_ring_monitor_fini(ctx);", "")
        src = body(src, "vkr_context_wait_ring_seqno", """   if (ring_seqno > UINT32_MAX)
      return false;
   if (!vkr_seqno_ge(ring->buffer.cur, (uint32_t)ring_seqno))
      vkr_ring_notify(ring);
   return !vkr_context_get_fatal(ctx) && vkr_seqno_ge(ring->buffer.cur, (uint32_t)ring_seqno);""")
        return src + '\n#include "renderer.inc"\n'
    if name == "vkr_queue.c":
        src = once(src, "      vk->ResetFences(dev->base.handle.device, 1, &sync->fence);",
                   """      if (vk->ResetFences(dev->base.handle.device, 1, &sync->fence) != VK_SUCCESS) {
         vk->DestroyFence(dev->base.handle.device, sync->fence, NULL);
         free(sync);
         return NULL;
      }""")
        src = splice(src, "   if (result == VK_ERROR_DEVICE_LOST) {\n      sync->device_lost",
                     "void\nvkr_queue_destroy", (HERE / "fence.inc").read_text())
        src = once(src, "   vkr_queue_sync_thread_fini(queue);", "   nn_collect(queue, true);")
        src = splice(src, "static int\nvkr_queue_thread", "struct vkr_queue *\nvkr_queue_create")
        src = splice(src, "   if (vkr_queue_sync_thread_init(queue))", "   list_inithead(&queue->base.track_head)",
                     "   list_inithead(&queue->sync_thread.syncs);\n")
        return sync_resources(src) if native else src
    if name == "vkr_device_memory.h":
        return once(src, "   struct vkr_object base;", """   struct vkr_object base;
   void *mapping, *cookie;
   size_t bytes;
   void (*release)(void *, void *, size_t);""")
    if name == "vkr_device_memory.c":
        if native:
            header = '#include "vkr_device_memory.h"'
            src = once(src, header, header + '\n#include "resource.h"')
        src = splice(src, "   /* translate VkImportMemoryResourceInfoMESA",
                     "   mem->device = dev;", (HERE / "memory.inc").read_text())
        src = splice(src, "   mem->might_export = might_export;", "   mem->allocation_size =")
        src = body(src, "vkr_dispatch_vkGetMemoryResourcePropertiesMESA",
                   '#include "resource-properties.inc"')
        return body(src, "vkr_device_memory_release", """   if (mem->mapping) {
      mem->release(mem->cookie, mem->mapping, mem->bytes);
      mem->device->proc_table.UnmapMemory(mem->device->base.handle.device,
                                          mem->base.handle.device_memory);
      mem->mapping = NULL;
   }""")
    if native and name == "vkr_physical_device.c":
        # The service implements these extensions. Keep the underlying
        # ICD capabilities separate so vkr never asks the OS for an fd.
        marker = "static void\nvkr_dispatch_vkGetPhysicalDeviceExternalSemaphoreProperties("
        src = once(src, marker, '#include "sync-properties.inc"\n\n' + marker)
        for kind in ("Fence", "Semaphore"):
            name = f"vkGetPhysicalDeviceExternal{kind}Properties"
            src = body(src, "vkr_dispatch_" + name, f"""   vn_replace_{name}_args_handle(args);
   nn_{kind.lower()}_properties(args->pExternal{kind}Info, args->pExternal{kind}Properties);""")
        src = once(src, "   exts = malloc(sizeof(*exts) * count);",
                   "   exts = malloc(sizeof(*exts) * (count + 4));")
        marker = "   physical_dev->extensions = realloc(exts, sizeof(*exts) * advertised_count);"
        return once(src, marker, """   exts[advertised_count++] = (VkExtensionProperties){
      "VK_KHR_external_fence_fd", VK_KHR_EXTERNAL_FENCE_FD_SPEC_VERSION };
   exts[advertised_count++] = (VkExtensionProperties){
      "VK_KHR_external_semaphore_fd", VK_KHR_EXTERNAL_SEMAPHORE_FD_SPEC_VERSION };
   exts[advertised_count++] = (VkExtensionProperties){
      "VK_KHR_external_memory_fd", VK_KHR_EXTERNAL_MEMORY_FD_SPEC_VERSION };
   exts[advertised_count++] = (VkExtensionProperties){
      "VK_EXT_external_memory_dma_buf", VK_EXT_EXTERNAL_MEMORY_DMA_BUF_SPEC_VERSION };
""" + marker)
    if name == "vkr_device.c":
        if native:
            # A client's last fence may be behind an unsignalled CPU
            # dependency. Never insert a new idle marker behind that wait.
            src = '#include "payload.h"\n' + once(
                src, "if (ctx->on_worker_thread) {\n      VkResult result = vk->DeviceWaitIdle",
                "if (ctx->on_worker_thread && !nn_discard_unposted(device)) {\n"
                "      VkResult result = vk->DeviceWaitIdle")
            src = splice(src, "   /* append extensions for our own use */",
                         "   struct vkr_device *dev =\n      vkr_context_alloc_object",
                         '#include "resource-extensions.inc"\n')
        # Revoke mappings before FreeMemory on implicit device destruction too.
        src = once(src, "      vkr_device_memory_release((struct vkr_device_memory *)obj);", "")
        return once(src, "         vk->FreeMemory(device, obj->handle.device_memory, NULL);",
                    "         vkr_device_memory_release((struct vkr_device_memory *)obj);\n"
                    "         vk->FreeMemory(device, obj->handle.device_memory, NULL);")
    return src


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Debian virglrenderer_1.3.0.orig.tar.bz2")
    parser.add_argument("output", type=Path)
    parser.add_argument("--native", action="store_true", help="use the private Nanami ICD")
    parser.add_argument("-j", type=int, default=min(4, os.cpu_count() or 1))
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    root = out / "source"
    with args.source.open("rb") as f:
        if hashlib.file_digest(f, "sha256").hexdigest() != DIGEST:
            raise ValueError("unexpected virglrenderer tarball")
    if not (root / "version").exists() or (root / "version").read_text() != DIGEST:
        with tarfile.open(args.source) as tar:
            tar.extractall(root, filter="data")
        (root / "version").write_text(DIGEST)
    src, = root.glob("*/src")
    venus = src / "venus"
    generated = out / "generated"
    generated.mkdir(exist_ok=True)
    run(sys.executable, "-B", venus / "vkr_device_object.py", "-o", generated,
        venus / "vkr_device_object.json")
    version = (src / "virgl-version.h.meson").read_text()
    for part, number in zip(("MAJOR", "MINOR", "MICRO"), ("1", "3", "0")):
        version = version.replace(f"@VIRGL_{part}_VERSION@", number)
    (generated / "virgl-version.h").write_text(version)
    (generated / "config.h").write_text("#define ENABLE_VENUS 1\n#define HAVE_PTHREAD 1\n#define ENABLE_RENDER_SERVER_WORKER_THREAD 1\n")
    for item in sorted(venus.glob("vkr_*.[ch]")):
        if item.name not in {"vkr_library.c", "vkr_allocator.c"}:
            text = adapt(item.name, item.read_text(), args.native)
            (generated / item.name).write_text(text)
    cc = [os.getenv("CC", "clang")]
    if args.native:
        cc = ["zig", "cc", "-target", "x86_64-linux-musl", "-femulated-tls",
              "-ffreestanding", "-fno-sanitize=all", "-fno-builtin", "-fno-stack-protector",
              "-mno-red-zone"]
    flags = ["-O2", "-std=gnu11", "-fPIC", "-ffunction-sections", "-fdata-sections",
             "-DHAVE_TIMESPEC_GET", "-DUTIL_ARCH_LITTLE_ENDIAN=1", "-DUTIL_ARCH_BIG_ENDIAN=0",
             "-DNDEBUG", "-D_GNU_SOURCE", "-Werror=implicit-function-declaration"]
    includes = [generated, HERE, HERE.parents[2] / "libs/nanami-venus/native", src, venus, src / "mesa", src / "mesa/compat",
                src / "mesa/util", src / "mesa/pipe", src / "gallium/auxiliary",
                src / "gallium/include", src / "drm/drm-uapi"]
    flags += ["-I" + str(path) for path in includes]
    if args.native:
        flags += ["-DNN_PRIVATE_IMPORT",
                  "-I" + str(HERE.parent / "mesa/native")]
    units = [u for u in sorted(generated.glob("vkr_*.c")) if u.name != "vkr_allocator.c"]
    units += [src / "mesa/util" / (n + ".c") for n in ["hash_table", "ralloc", "bitscan"]]

    def compile_unit(path):
        obj = out / (path.stem + ".o")
        run(*cc, *flags, "-c", path, "-o", obj)
        return obj

    with concurrent.futures.ThreadPoolExecutor(args.j) as pool:
        objs = list(pool.map(compile_unit, units))
    partial = out / "renderer.ro"
    exports = EXPORTS + (["nn_vkr_export_bo"] if args.native else [])
    run("ld.lld", "-r", "--gc-sections", "--strip-debug", "-o", partial,
        *["--undefined=" + name for name in exports], *objs)
    # Localize virglrenderer's older copy of Mesa util, so that it cannot
    # resolve (or interpose on) any of the resident Vulkan driver's symbols.
    rename = ["--redefine-sym=vkGetInstanceProcAddr=vk_icdGetInstanceProcAddr"] if args.native else []
    run("llvm-objcopy", "--strip-debug", *rename,
        *["--keep-global-symbol=" + name for name in exports], partial, out / "renderer.o")


if __name__ == "__main__":
    main()

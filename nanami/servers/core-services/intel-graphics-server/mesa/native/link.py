"""Link identical resident Mesa objects for Nanami and the host ABI test."""
import hashlib
from itertools import pairwise
import json
from pathlib import Path
import re
import shlex
import subprocess


HERE = Path(__file__).resolve().parent
CC = ["zig", "cc", "-target", "x86_64-linux-musl", "-fPIC", "-femulated-tls",
      "-O2", "-fno-sanitize=all", "-fno-stack-protector", "-ffreestanding",
      "-mno-red-zone", "-ffunction-sections", "-fdata-sections", "-fno-builtin"]
VENUS = tuple("nn_vkr_" + op for op in "caps create destroy submit fence defer poll attach detach map unmap share_types export_bo".split())
EXPORTS = VENUS + ("nanami_intel_step", "nanami_intel_run", "nanami_intel_init", "nanami_intel_probe", "vk_icdGetInstanceProcAddr",
           "vk_icdGetPhysicalDeviceProcAddr", "vk_icdNegotiateLoaderICDInterfaceVersion")


def adapt(name, text, once, splice):
    if name == "vulkan/runtime/vk_queue.c":
        return text + '\n#include "native/drain.inc"\n'
    if name == "intel/vulkan/i915/anv_kmd_backend.c":
        # EXTERNAL marks dedicated export storage. The private ABI has no
        # /dev/dri fd. No foreign or protected backing may enter gem_create.
        return once(text, "(ANV_BO_ALLOC_EXTERNAL | ANV_BO_ALLOC_PROTECTED)",
                    "ANV_BO_ALLOC_PROTECTED")
    if name.endswith(("/anv_allocator.c", "/anv_device.c")) and "/i915/" not in name:
        text = once(text, '#include "anv_private.h"',
                    '#include "anv_private.h"\n#define NN_ANV\n#include "native/resource.h"')
    if name in ("intel/vulkan/anv_device.c", "intel/vulkan_hasvk/anv_device.c"):
        marker = "   vk_foreach_struct_const(ext, pAllocateInfo->pNext) {"
        text = once(text, marker, """   uint32_t nn_resource_id = 0;
   vk_foreach_struct_const(ext, pAllocateInfo->pNext) {
      if ((uint32_t)ext->sType == NN_IMPORT_MEMORY_RESOURCE_INFO_MESA) {
         struct nn_import_memory request;
         memcpy(&request, ext, sizeof(request));
         if (!request.resource || nn_resource_id) {
            result = vk_error(device, VK_ERROR_INVALID_EXTERNAL_HANDLE);
            goto fail;
         }
         nn_resource_id = request.resource;
         continue;
      }""")
        marker = "   if (fd_info && fd_info->handleType) {"
        text = once(text, marker, '#include "native/import.inc"\n' + marker)
        # The two private ICDs use different BO layouts. Keep their handles
        # local to the active producer and never export a slab allocation.
        external = ("bo->is_external" if "hasvk" in name else
                    "!bo->slab_parent && anv_bo_is_external(bo)")
        text += f"""
uint32_t nn_anv_export_bo(VkDeviceMemory memory)
{{
   ANV_FROM_HANDLE(anv_device_memory, mem, memory);
   const struct anv_bo *bo = mem->bo;
   return bo && {external} ? bo->gem_handle : 0;
}}
"""
    if name == "util/perf/u_trace.c":
        # The non-Perfetto context knows its complete trace mask at init.
        # Avoid starting a worker for a disabled tracing facility.
        return once(text, "#else\n   queue_init(utctx);\n#endif",
                    "#else\n   if (utctx->enabled_traces & U_TRACE_TYPE_REQUIRE_QUEUING)\n"
                    "      queue_init(utctx);\n#endif")
    if name.endswith("/anv_allocator.c"):
        # Reuse the driver's own VMA allocation, BO caching, repeated
        # import checks and error paths. Resolve a private grant in place
        # of both PRIME_FD_TO_HANDLE and the file-size query.
        begin = text.index("\nVkResult\nanv_device_import_bo(")
        end = text.index("\n}\n", begin) + 3
        original = text[begin:end]
        resource = once(original, "anv_device_import_bo(", "nn_anv_import_bo(")
        resource = once(resource, "int fd,", "uint32_t resource, uint64_t bytes, uint32_t memory_type,")
        resource = once(resource, "anv_gem_fd_to_handle(device, fd)",
                        "nn_import(resource, bytes, memory_type)")
        resource = once(resource, "lseek(fd, 0, SEEK_END)", "(off_t)bytes")
        # Leave no Linux fd route in the embedded allocator.
        disabled = original[:original.index("\n{")] + (
            "\n{\n   return vk_error(device, VK_ERROR_INVALID_EXTERNAL_HANDLE);\n}\n")
        text = text[:begin] + resource + disabled + text[end:]
        # Only CPU state metadata. State indices survive a growth. Retain
        # earlier snapshots until finish for a pending by-value return across
        # anv_state_pool_return_chunk. Device-visible BOs never move.
        text = splice(text, "   /* Just make it 2GB up-front.", "   if (!u_vector_init(",
                      "   table->fd = -1;\n")
        text = splice(text, "   /* Just leak the old map", "   cleanup->map = map;",
                      """   map = calloc(1, size);
   if (!map)
      return vk_error(table->device, VK_ERROR_OUT_OF_HOST_MEMORY);
   if (table->size)
      memcpy(map, table->map, table->size);

""")
        text = text.replace("   close(table->fd);", "")
        text = text.replace("munmap(cleanup->map, cleanup->size);", "free(cleanup->map);", 1)
    if name in ("intel/vulkan/anv_physical_device.c", "intel/vulkan_hasvk/anv_device.c"):
        # Native processes have no dl_iterate_phdr. Preserve Mesa's UUID
        # inputs by fingerprinting the entire relocated driver at build time.
        text = splice(text, "   const struct build_id_note *note =",
                      "   struct mesa_sha1 sha1_ctx;",
                      """   extern const uint8_t nn_link_identity[20];
   memcpy(device->driver_build_sha1, nn_link_identity, sizeof(nn_link_identity));

""")
        text = once(text, "build_id_data(note), build_id_len",
                    "nn_link_identity, sizeof(nn_link_identity)")
    return text


def toolchain_archives(log, output):
    # With an empty cache Zig also links startup objects such as crt1.o.
    # Only the link for our executable describes its C++ runtime.
    commands = (shlex.split(line) for line in log.splitlines() if line.startswith("ld.lld "))
    links = [args for args in commands if ("-o", str(output)) in pairwise(args)]
    if len(links) != 1:
        raise ValueError(f"expected one Zig link for {output}, found {len(links)}")
    libs = ("libc++abi.a", "libc++.a", "libunwind.a", "libcompiler_rt.a")
    selected = [arg for arg in links[0] if Path(arg).name in libs]
    if tuple(Path(arg).name for arg in selected) != libs:
        raise ValueError("unexpected C++ toolchain archives or link order")
    return selected


def prepare(root, sysroot):
    out = root / "nanami"
    # Ask the same toolchain for its actual C++ archives, never select a
    # random cache entry or depend on the host's glibc and libstdc++.
    probe = subprocess.run(
        ["zig", "c++", "-target", "x86_64-linux-musl", "-fPIC", "-O2",
         "-fno-sanitize=all", "-fno-stack-protector", "-v", "-x", "c++",
         "-", "-o", out / "toolchain"], cwd=root, text=True, capture_output=True,
        input="int main() { return 0; }\n", check=True)
    cxx = toolchain_archives(probe.stderr, out / "toolchain")
    srcdir = Path(json.loads((root / "meson-info/meson-info.json").read_text())["directories"]["source"])
    abi = Path(json.loads(subprocess.check_output(["zig", "env"]))["lib_dir"]).resolve() / "libcxxabi"
    subprocess.run(["zig", "c++", *CC[2:], "-std=c++14", "-fno-exceptions", "-fno-rtti",
                    "-D_LIBCXXABI_HAS_NO_THREADS", "-I", abi / "include", "-c",
                    abi / "src/cxa_exception_storage.cpp", "-o", out / "cxa.o"], cwd=root, check=True)
    renderer = sysroot / "lib/nanami-venus-renderer.o"
    if not renderer.is_file():
        raise ValueError("run nanami/servers/core-services/intel-graphics-server/venus/build.py --native and install " + str(renderer))
    runtime = [out / "cxa.o", renderer]
    shaders = HERE.parents[5] / "tests/graphics"
    for shader in ("triangle.vert", "triangle.frag", "verify.comp"):
        name = shader.split(".")[-1]
        subprocess.run(["glslangValidator", "-V", "--vn", name, "-o", out / (name + ".h"),
                        shaders / shader], check=True)
    for src in ("heap", "runtime", "probe", "check"):
        obj = out / (src + ".o")
        subprocess.run([*CC, "-I", out, "-I", srcdir / "include", "-c", HERE / (src + ".c"),
                        "-o", obj], cwd=root, check=True)
        runtime.append(obj)
    return runtime, [*cxx[:-1], sysroot / "musl/lib/libc.a", cxx[-1]]


def audit(path):
    # Fail closed if the selected Mesa, libc or C++ objects still depend on
    # any host syscall path or thread register. A9N owns FS on this target.
    dyn = subprocess.check_output(["readelf", "-d", path], text=True)
    if "NEEDED" in dyn:
        raise ValueError("native driver has a dynamic dependency")
    with subprocess.Popen(["objdump", "-d", "--no-show-raw-insn", path],
                          text=True, stdout=subprocess.PIPE) as p:
        symbol = ""
        rejected = set()
        ops = re.compile(r":\s+(syscall|sysenter)\b|\bint\s+\$0x80|%[fg]s:")
        for line in p.stdout:
            if line.endswith(">:\n"):
                symbol = line.strip()
            if ops.search(line):
                rejected.add(symbol)
    if p.returncode or rejected:
        raise ValueError("OS-specific code in native driver: " + ", ".join(sorted(rejected)))


def finish(root, target, suffix, script, args, toolchain):
    runtime, libs = toolchain
    inputs = []
    for arg in args:
        if arg in ("-Wl,--whole-archive", "-Wl,--no-whole-archive"):
            inputs.append(arg[4:])
        elif arg.endswith((".a", ".o")):
            inputs.append(arg)
    out = target.parent
    tag = "hasvk" if suffix else "anv"
    partial = out / (tag + ".ro")
    combined = out / (tag + ".o")
    identity = out / (tag + "-id.o")

    def run(*cmd, **kwargs):
        subprocess.run(cmd, cwd=root, check=True, **kwargs)

    roots = ["--undefined=" + name for name in EXPORTS]
    run("ld.lld", "-r", "-T", HERE / "init.ld", "--strip-debug", "--gc-sections",
        *roots, "-o", partial, *runtime, *inputs, *libs)
    # Some lld versions keep debug relocations for relocatable output.
    run("llvm-objcopy", "--strip-debug", partial)
    with partial.open("rb") as f:
        digest = hashlib.file_digest(f, 'sha256').digest()[:20]
    data = ",".join(map(str, digest))
    run(*CC, "-x", "c", "-c", "-", "-o", identity, text=True,
        input=f"const unsigned char nn_link_identity[20] = {{{data}}};\n")
    run("ld.lld", "-r", "-o", combined, partial, identity)
    run("ld.lld", "-shared", "-Bsymbolic", "--gc-sections", "--no-undefined",
        "--version-script", script, "--build-id=sha1", "-o", target, combined)
    audit(target)
    namespaced = out / (tag + "-native.o")
    run("llvm-objcopy", "--prefix-symbols=" + tag + "_", combined, namespaced)
    archive = out / ("libnanami_" + tag + ".a")
    run("llvm-ar", "crs", archive, namespaced)

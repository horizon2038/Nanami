#!/usr/bin/env python3
"""Build private Mesa 26.0.3 ICDs from an existing trusted Meson build.

Reuse generated headers, compiler options and static objects. Leave Mesa
sources, archives, manifests, driver libraries and the host ICDs untouched.
"""
import json
import os
from pathlib import Path
import shlex
import subprocess

import inventory


HERE = Path(__file__).resolve().parent
ADAPTER = HERE.parents[1] / "nanami/servers/core-services/intel-graphics-server/mesa"
KMD = "intel/vulkan/i915/anv_kmd_backend.c"
BATCH = "intel/vulkan/i915/anv_batch_chain.c"
ALLOCATOR = "intel/vulkan/anv_allocator.c"
GEM = "intel/vulkan/anv_gem.c"
HASVK = "intel/vulkan_hasvk/anv_gem.c"
SYNC = "vulkan/runtime/vk_drm_syncobj.c"
VK_DEVICE = "vulkan/runtime/vk_device.c"
VK_QUEUE = "vulkan/runtime/vk_queue.c"


def once(text, old, new):
    if text.count(old) != 1:
        raise ValueError("unexpected Mesa source at " + old)
    return text.replace(old, new)


def body(text, function, replacement):
    """Replace a top-level C definition in the pinned, formatted sources."""
    signature = "\n" + function + "("
    if text.count(signature) != 1:
        raise ValueError("unexpected Mesa definition of " + function)
    start = text.index("\n{\n", text.index(signature)) + 3
    end = text.index("\n}\n", start)
    return text[:start] + "   " + replacement + text[end:]


def backend(name, text):
    text = '#include "nanami_intel.h"\n' + text
    if name == VK_DEVICE:
        # Each resident producer has its own synchronous callback stream.
        # A worker thread cannot call into that stream. Keep the real
        # timeline payloads and use Mesa's per-device queue drain on submit
        # and vkSignalSemaphore instead of blocking on a future point.
        return inventory.splice(text, '      if (os_get_option("MESA_VK_ENABLE_SUBMIT_THREAD"))',
                                "\n   default:", """      device->submit_mode = VK_QUEUE_SUBMIT_MODE_DEFERRED;
      break;
""")
    if name == VK_QUEUE:
        # All of our syncs support WAIT_PENDING. A binary semaphore can
        # itself depend on a deferred timeline wait on a different queue.
        text = inventory.splice(text, "         /* In emulated timeline mode,",
                                "         result = vk_sync_wait(", "")
        # Reuse Mesa's immediate-mode binary payload consumption, including
        # the exception for wait + re-signal in the same submission.
        start = text.index("      if (vk_device_supports_threaded_submit(device) &&\n")
        end = text.index("      vk_queue_submit_destroy(queue, submit);", start)
        reset = once(text[start:end], "vk_device_supports_threaded_submit(device) &&\n          ", "")
        reset = once(reset, "goto fail;", "goto done;")
        after = "      submit_count++;\n\n      list_del(&submit->link);"
        return once(text, after, reset + after)
    if name == KMD:
        text = body(text, "i915_gem_create", """if (num_regions != 1 ||
       regions[0] != device->physical->sys.region ||
       (alloc_flags & (ANV_BO_ALLOC_EXTERNAL | ANV_BO_ALLOC_PROTECTED)))
      return 0;
   return nn_create(size, actual_size);""")
        text = body(text, "i915_gem_close", "nn_close(bo->gem_handle);")
        text = body(text, "i915_gem_mmap",
                    "return placed_addr ? MAP_FAILED : nn_map(bo->gem_handle, offset, size);")
        return body(text, "i915_gem_create_userptr", "return 0;")
    if name == BATCH:
        return once(text, "i915_gem_execbuf_ioctl(device->fd, device->info, execbuf)",
                    "nn_execute(execbuf)")
    if name == ALLOCATOR:
        # Preserve Mesa's slab/base adjustments before matching the lease.
        start = text.index("   if (replace) {", text.index("\nanv_device_unmap_bo("))
        end = text.index("\n}\n", start)
        return text[:start] + """   if (replace || nn_unmap(map, map_size))
      return vk_error(device, VK_ERROR_MEMORY_MAP_FAILED);
   return VK_SUCCESS;""" + text[end:]
    if name in (HASVK, GEM):
        text = body(text, "anv_gem_wait", "return nn_wait(gem_handle);")
        if name == GEM:
            return text
    if name == HASVK:
        text = body(text, "anv_gem_create", "return nn_create(size, NULL);")
        text = body(text, "anv_gem_close", "nn_close(gem_handle);")
        text = body(text, "anv_gem_mmap", "return nn_map(gem_handle, offset, size);")
        text = body(text, "anv_gem_munmap", "nn_unmap(p, size);")
        text = body(text, "anv_gem_userptr", "return 0;")
        return body(text, "anv_gem_execbuffer", "return nn_execute(execbuf);")
    return inventory.adapt(name, text, body, once)


def build(root, sysroot=None):
    def output(*args):
        return subprocess.check_output(args, cwd=root, text=True)

    def run(*args):
        subprocess.run(args, cwd=root, check=True)

    info = json.loads((root / "meson-info/intro-projectinfo.json").read_text())
    if info["version"] != "26.0.3" or info["descriptive_name"] != "mesa":
        raise ValueError("expected the pinned Mesa 26.0.3 build")
    directory = root / "nanami"
    directory.mkdir(exist_ok=True)
    libraries = {suffix: f"src/intel/vulkan{suffix}/libvulkan_intel{suffix}.so"
                 for suffix in ("", "_hasvk")}
    jobs = ("-j", os.environ.get("JOBS", "3"))
    manifests = {suffix: str(Path(library).with_name(f"intel{suffix}_devenv_icd.x86_64.json"))
                 for suffix, library in libraries.items()}
    if sysroot:
        from native import link as native_link
        # The cross build needs objects and generated headers only, never
        # Mesa's Linux ICD or the OS' dynamic linker.
        targets = set()
        for lib in libraries.values():
            command = shlex.split(output("ninja", "-t", "commands", lib).splitlines()[-1])
            targets.update(x for x in command if x.endswith((".a", ".o")) and not x.startswith("/"))
        run("ninja", *jobs, *sorted(targets), *manifests.values())
        toolchain = native_link.prepare(root, sysroot)
    else:
        run("ninja", *jobs, *libraries.values(), *manifests.values())
    entries = json.loads((root / "compile_commands.json").read_text())
    objects = {}
    sources = {}

    def compile_source(name, override=None):
        entry, = [e for e in entries if e["file"].endswith("/src/" + name)]
        original = (root / entry["file"]).resolve()
        if override:
            source = ADAPTER / override
        else:
            source = directory / name.replace("/", "_")
            generated = backend(name, original.read_text())
            if sysroot:
                generated = native_link.adapt(name, generated, once, inventory.splice)
            if not source.exists() or source.read_text() != generated:
                source.write_text(generated)
        obj = directory / (source.name + ".o")
        cc = shlex.split(entry["command"])
        dep = obj.with_suffix(".d")
        if obj.exists() and dep.exists():
            paths = shlex.split(dep.read_text().replace("\\\n", " ").split(":", 1)[1])
            files = [root / path for path in paths] + [root / "compile_commands.json", Path(__file__)]
            if all(path.is_file() and path.stat().st_mtime_ns < obj.stat().st_mtime_ns
                   for path in files):
                return entry["output"], str(obj.relative_to(root))
        run(*cc[:cc.index("-MD")], "-I", ADAPTER, "-I", HERE, "-iquote", original.parent,
            "-MD", "-MF", dep, "-c", source, "-o", obj)
        return entry["output"], str(obj.relative_to(root))

    extra = ("intel/vulkan_hasvk/anv_allocator.c", "util/perf/u_trace.c") if sysroot else ()
    for name in (KMD, BATCH, ALLOCATOR, HASVK, GEM, SYNC, VK_DEVICE, VK_QUEUE,
                 *inventory.SOURCES, *extra):
        key, value = compile_source(name, "sync.c" if name == SYNC else None)
        objects[key] = value
        sources[key] = name
    _, device = compile_source(KMD, "device.c")
    # Meson/Ninja creates thin archives. Expand only the archives
    # containing our objects, preserving archive ordering and link semantics.
    for suffix, library in libraries.items():
        commands = output("ninja", "-t", "commands", library)
        link = shlex.split(commands.splitlines()[-1])
        target = directory / Path(library).name
        link[link.index(library)] = str(target)
        index = link.index("-Wl,--version-script") + 1
        script = directory / "nanami.sym"
        original = (root / link[index]).read_text()
        exports = "global:\n\t\tnanami_intel_run;"
        if sysroot:
            exports += "\n\t\tnanami_intel_step;\n\t\tnanami_intel_init;\n\t\tnanami_intel_probe;"
            exports += "".join("\n\t\t" + name + ";" for name in native_link.VENUS)
        script.write_text(once(original, "global:", exports))
        link[index] = str(script)
        args = [link[0], device]
        changed = set()
        for arg in link[1:]:
            if any(key.startswith(arg + ".p/") for key in objects):
                paths = output("ar", "t", arg).splitlines()
                if not all((root / path).is_file() for path in paths):
                    raise ValueError("expected a Meson thin archive " + arg)
                archive = directory / Path(arg).name
                archive.unlink(missing_ok=True)
                changed.update(set(paths).intersection(objects))
                run("ar", "crsT", archive, *(root / objects.get(path, path) for path in paths))
                args.append(str(archive))
            else:
                if arg in objects:
                    changed.add(arg)
                args.append(objects.get(arg, arg))
        other = "intel/vulkan/" if suffix else "intel/vulkan_hasvk/"
        expected = {name for name in sources.values() if not name.startswith(other)}
        actual = {sources[key] for key in changed}
        if actual != expected:
            raise ValueError(f"unexpected Mesa object set for {library}: {actual ^ expected}")
        if sysroot:
            native_link.finish(root, target, suffix, script, args, toolchain)
        else:
            run(*args)
        manifest = root / manifests[suffix]
        data = json.loads(manifest.read_text())
        data["ICD"]["library_path"] = str(target)
        (directory / manifest.name).write_text(json.dumps(data, indent=2) + "\n")


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mesa", type=Path)
    parser.add_argument("--native", type=Path, help="musl cross sysroot")
    args = parser.parse_args()
    build(args.mesa.resolve(), args.native.resolve() if args.native else None)

"""Build component-owned dependencies with Linux amd64 tools."""
import errno
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import uuid


REPO = Path(__file__).resolve().parents[1]
REGISTRY = REPO / "nanami/servers/vendor/graphics.toml"
CONTAINER = """\
set -eu
export DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8
tar -xf -
{
    apt-get update
    apt-get install -y --no-install-recommends python3 "$@"
    python3 -B xtask/foreign.py --inside "$RECIPE"
} >&2
tar -C result -cf - .
"""


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fetch(directory, url, expected, offline):
    path = directory / url.rsplit("/", 1)[1]
    if not path.exists():
        if offline:
            raise ValueError(f"missing offline source {path}")
        directory.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=directory) as temp:
            subprocess.run(["curl", "-q", "--fail", "--location", "--proto", "=https", "--retry", "3",
                            "--output", temp.name, url], check=True)
            if digest(Path(temp.name)) != expected:
                raise ValueError(f"SHA-256 mismatch for {url}")
            try:
                os.link(temp.name, path)
            except FileExistsError:
                # Two independent components can request the same Mesa source.
                if not path.is_file() or digest(path) != expected:
                    raise ValueError(f"SHA-256 mismatch for {path}")
    elif not path.is_file() or digest(path) != expected:
        raise ValueError(f"SHA-256 mismatch for {path}")
    return path


def unpack(archive, result, files):
    result.mkdir()
    pending = set(files)
    with tarfile.open(archive, "r:") as source:
        for member in source:
            name = member.name.removeprefix("./")
            if member.isdir():
                continue
            if name not in pending or not member.isfile() or not 0 < member.size <= 128 * 1024**2:
                raise ValueError(f"unexpected graphics build output {member.name}")
            pending.remove(name)
            target = result / name
            target.parent.mkdir(parents=True, exist_ok=True)
            with source.extractfile(member) as src, target.open("xb") as dst:
                shutil.copyfileobj(src, dst)
    if pending:
        raise ValueError(f"missing graphics build outputs {sorted(pending)}")


def inputs(manifest, recipe):
    paths = {manifest, Path(__file__).resolve(), REGISTRY}
    for pattern in recipe["inputs"]:
        matches = [p for p in REPO.glob(pattern) if p.is_file() and not p.is_symlink()]
        if not matches:
            raise ValueError(f"no inputs for {pattern} in {manifest}")
        paths.update(matches)
    return sorted(paths)


def build(recipe, archives, work, result):
    """Commands use explicit paths. Host utilities never run a target binary."""
    env = dict(os.environ, JOBS=os.getenv("JOBS", "3"), PYTHONDONTWRITEBYTECODE="1")
    if not env["JOBS"].isdecimal() or int(env["JOBS"]) == 0:
        raise ValueError("JOBS must be a positive integer")
    if "zig" in archives:
        tools = work / "zig"
        tools.mkdir()
        subprocess.run(["tar", "-xf", archives["zig"], "-C", tools, "--strip-components=1",
                        "--no-same-owner"], check=True)
        env["PATH"] = str(tools) + os.pathsep + env["PATH"]
    for command in recipe["commands"]:
        argv = [arg.format(work=work, **archives) for arg in command]
        subprocess.run(argv, cwd=REPO, env=env, stdout=sys.stderr, check=True)
    result.mkdir()
    for name, source in recipe["outputs"].items():
        target = result / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(work / source, target)


def container_build(manifest, recipe, paths, archives, work, result, image):
    if shutil.which("docker") is None:
        raise ValueError(f"Docker is needed to build {manifest.relative_to(REPO)} on a cache miss")
    name = "nanami-build-" + uuid.uuid4().hex
    command = ["docker", "run", "--rm", "-i", "--platform", "linux/amd64", "--name", name,
               "--workdir", "/build", "--env", "RECIPE=" + str(manifest.relative_to(REPO)),
               "--env", "JOBS=" + os.getenv("JOBS", "3"), "--env",
               "PATH=/usr/lib/llvm-19/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
               image, "/bin/sh", "-ec", CONTAINER, "nanami-build", *recipe["packages"]]
    # No host mounts, device access or extra capabilities. Only the declared
    # sources enter the container, only the declared regular files leave it.
    with tarfile.open(work / "input.tar", "w", dereference=True) as archive:
        for path in paths:
            archive.add(path, str(path.relative_to(REPO)), recursive=False)
        for key, path in archives.items():
            archive.add(path, "sources/" + key, recursive=False)
    try:
        with (work / "input.tar").open("rb") as src, (work / "result.tar").open("xb") as dst:
            subprocess.run(command, stdin=src, stdout=dst, check=True)
    finally:
        try:
            subprocess.run(["docker", "rm", "--force", name], stdout=subprocess.DEVNULL,
                           stderr=subprocess.DEVNULL, timeout=20, check=False)
        except (OSError, subprocess.TimeoutExpired) as error:
            print(f"Warning: could not clean container {name}: {error}", file=sys.stderr)
    unpack(work / "result.tar", result, recipe["outputs"])


def checked_cache(dest, files):
    if json.loads((dest / "checksums.json").read_text()) != {k: digest(dest / k) for k in files}:
        raise ValueError(f"damaged build cache {dest}")
    return dest


def prepare(manifest, cache, backend, image, offline, cargo=False):
    manifest = manifest.resolve()
    recipe = tomllib.loads(manifest.read_text())
    paths = inputs(manifest, recipe)
    registry = tomllib.loads(REGISTRY.read_text())
    # Tool containers produce the same amd64 payload on Apple Silicon and
    # Linux. Keep native builds separate, including local compiler overrides.
    toolchain = image if backend == "docker" else [os.getenv(k) for k in
        ("CC", "CXX", "CFLAGS", "CXXFLAGS", "LDFLAGS", "PATH", "PKG_CONFIG_PATH", "NANAMI_MESA_TOOLS")]
    # A Zig update affects Intel, but neither Mesa client consumes Zig.
    sources = {name: registry[name] for name in recipe["sources"]}
    tracked = [(str(p.relative_to(REPO)), digest(p)) for p in paths if p != REGISTRY]
    signature = json.dumps([backend, toolchain, sources, tracked], sort_keys=True)
    key = hashlib.sha256(signature.encode()).hexdigest()
    dest = cache.absolute() / "artifacts" / key
    files = recipe["outputs"]
    if cargo:
        for path in paths:
            print(f"cargo:rerun-if-changed={path}")
    if dest.exists():
        print(f"Using cached {manifest.relative_to(REPO)} in {dest}", file=sys.stderr)
        return checked_cache(dest, files)
    if backend == "docker" and offline:
        raise ValueError(f"offline build needs cached outputs for {manifest.relative_to(REPO)}")
    if backend == "native" and (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        raise ValueError("native tools require Linux x86_64, use the amd64 Docker builder")
    archives = {name: fetch(cache.absolute() / "sources", pin["url"], pin["sha256"], offline)
                for name, pin in sources.items()}
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent, prefix=".build-") as directory:
        work = Path(directory)
        result = work / "result"
        if backend == "docker":
            container_build(manifest, recipe, paths, archives, work, result, image)
        else:
            build(recipe, archives, work, result)
        checksums = {k: digest(result / k) for k in files}
        (result / "checksums.json").write_text(json.dumps(checksums, indent=2) + "\n")
        try:
            result.rename(dest)
        except OSError as error:
            # Concurrent consumers can publish the same complete artifact.
            if error.errno not in (errno.EEXIST, errno.ENOTEMPTY):
                raise
            return checked_cache(dest, files)
    return dest


def main():
    mode, file = sys.argv[1:]
    manifest = Path(file)
    if mode == "--inside":
        recipe = tomllib.loads(manifest.read_text())
        archives = {k: REPO / "sources" / k for k in recipe["sources"]}
        build(recipe, archives, REPO, REPO / "result")
        return
    if mode not in ("--cargo", "--prepare"):
        raise ValueError("expected --cargo or --prepare and a component manifest")
    cache = REPO / os.getenv("NANAMI_BUILD_CACHE", "out/dependencies")
    local = (platform.system(), platform.machine()) == ("Linux", "x86_64")
    backend = os.getenv("NANAMI_BUILD_BACKEND") or ("native" if local and not shutil.which("docker") else "docker")
    if backend not in ("docker", "native"):
        raise ValueError("NANAMI_BUILD_BACKEND must be docker or native")
    dest = prepare(manifest, cache, backend, os.getenv("NANAMI_BUILD_IMAGE", "debian:trixie-slim"),
                   os.getenv("CARGO_NET_OFFLINE") == "true", cargo=mode == "--cargo")
    if mode == "--cargo":
        for path in sorted(dest.iterdir()):
            print(f"cargo:rerun-if-changed={path}")
        print(f"cargo:rustc-link-search=native={dest}")
    else:
        print(dest)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as error:
        sys.exit(f"Component build failed: {error}")

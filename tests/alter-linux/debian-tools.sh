#!/bin/sh
# Real Debian programs; run only in a disposable, networked test VM.
if test "${1:-}" = --terminal; then
    # Keep the command typed through the emulated USB keyboard short.
    # Echo the exact requested profile only after all its checks return.
    test "$#" -eq 3 || exit 2
    case "$2" in desktop|gpu|observer) ;; *) exit 2 ;; esac
    case "$3" in normal|churn) ;; *) exit 2 ;; esac
    status=0
    if test "$3" = churn; then
        sh "$0" --process-churn || status=$?
    fi
    if test "$status" -eq 0; then
        case "$2" in
            gpu) sh "$0" --gpu || status=$? ;;
            observer) sh "$0" --gpu-observer || status=$? ;;
        esac
    fi
    if test "$status" -eq 0; then
        sh "$0" --interactive-install || status=$?
    fi
    printf '%s %s %s\n' "$2" "$3" "$status" > /tmp/debian-desktop-terminal-result
    exit "$status"
fi
if test "${1:-}" = --gpu-observer; then
    exec > /tmp/debian-gpu.log 2>&1
    set -eu
    # The isolated test endpoint accepts work but never executes it.
    # Use renderer queries for feedback and demand each pixel failure.
    VN_PERF=no_fence_feedback vk-check venus-intel external-map
    status=0
    VN_PERF=no_fence_feedback vk-check venus-intel x11 || status=$?
    echo "DEBIAN-REJECT-$status"
    test "$status" -eq 1
    for interface in x11 glx; do
        case "$interface" in
            x11) echo DEBIAN-EGL-BEGIN ;;
            glx) echo DEBIAN-GLX-BEGIN ;;
        esac
        status=0
        VN_PERF=no_fence_feedback,no_semaphore_feedback gl-check venus-intel "$interface" || status=$?
        echo "DEBIAN-GL-REJECT-$status"
        test "$status" -eq 1
    done
    exit 0
fi
if test "${1:-}" = --gpu; then
    exec > /tmp/debian-gpu.log 2>&1
    set -eu
    export NANAMI_CHECK_X11=1
    vk-check venus-intel x11
    echo DEBIAN-EGL-BEGIN
    gl-check venus-intel x11
    echo DEBIAN-GLX-BEGIN
    gl-check venus-intel glx
    exit 0
fi
if test "${1:-}" = --interactive-install; then
    status=0
    script -q -e -c 'apt -y --reinstall install fastfetch libyyjson0' /tmp/debian-install-tty.log || status=$?
    if grep -Eq 'Cannot mmap|Cannot allocate memory|Failed to fork|FATAL|error processing|returned an error' /tmp/debian-install-tty.log; then
        status=1
    fi
    exit "$status"
fi
if test "${1:-}" = --process-churn; then
    set -eu
    printf 'first\nsecond\n' > /tmp/nanami-pipe-input
    iteration=0
    while test "$iteration" -lt 600; do
        test "$(cat /tmp/nanami-pipe-input | wc -l)" -eq 2
        iteration=$((iteration + 1))
    done
    rm /tmp/nanami-pipe-input
    printf 'DEBIAN-PIPE-CHURN-PASS iterations=%s\n' "$iteration"
    exit 0
fi
test "$#" -eq 0 || exit 2
exec > /tmp/debian-tools.log 2>&1
set -eux
# Exercise the raw Linux dirent64 ABI as well as GNU find's physical/logical
# walks. APT passes symlinked .deb archives to dpkg's recursive unpack path.
dirents=$(mktemp -d /tmp/nanami-dirents-XXXXXX)
mkdir "$dirents/source" "$dirents/links"
printf test > "$dirents/source/test.deb"
ln -s "$dirents/source/test.deb" "$dirents/links/test.deb"
test "$(stat -c %F "$dirents/links/test.deb")" = 'symbolic link'
test "$(stat -Lc %F "$dirents/links/test.deb")" = 'regular file'
test "$(find -P "$dirents/links" -mindepth 1 -printf '%y')" = l
test "$(find -L "$dirents/links" -mindepth 1 -printf '%y')" = f
test "$(find -L "$dirents" -type f -name '*.deb' -printf x)" = xx
test "$(find -L "$dirents" -type f -name '*.deb' | wc -l)" -eq 2
perl -e '
    use strict;
    use warnings;
    use Socket qw(AF_UNIX SOCK_STREAM sockaddr_un);
    my $root = shift;
    socket(my $socket, AF_UNIX, SOCK_STREAM, 0) or die "socket: $!";
    bind($socket, sockaddr_un("$root/socket")) or die "bind: $!";
    for my $directory ($root, "$root/source", "$root/links") {
        sysopen(my $fd, $directory, 0) or die "open directory: $!";
        while (1) {
            my $buffer = "\0" x 4096;
            my $bytes = syscall(217, fileno($fd), $buffer, length($buffer)); # amd64 getdents64
            if ($bytes < 0) { die "getdents64: $!"; }
            if ($bytes == 0) { last; }
            for (my $offset = 0; $offset < $bytes;) {
                my ($inode, $next, $length, $type) = unpack("Q Q S C", substr($buffer, $offset, 19));
                if ($length < 24 || $offset + $length > $bytes) { die "invalid dirent length"; }
                my ($name) = split(/\0/, substr($buffer, $offset + 19, $length - 19));
                my @stat = lstat("$directory/$name");
                if (!@stat) { die "lstat: $!"; }
                if ($inode != $stat[1] || $type != (($stat[2] & 0170000) >> 12)) {
                    die "dirent/stat mismatch: $directory/$name inode=$inode type=$type mode=$stat[2]";
                }
                $offset += $length;
            }
        }
        close($fd) or die "close: $!";
    }
    close($socket) or die "close socket: $!";
    unlink("$root/socket") or die "unlink socket: $!";
' "$dirents"
rm "$dirents/links/test.deb" "$dirents/source/test.deb"
rmdir "$dirents/links" "$dirents/source" "$dirents"
printf 'DEBIAN-DIRENT-TYPES-PASS\n'
ping -n -c 1 -W 5 10.0.2.2
getent ahostsv4 google.com
curl -4 --fail --max-time 30 --head https://deb.debian.org/debian/
rm -f /tmp/nanami-file-that-does-not-exist
perl -MErrno=ENOENT,ENOTDIR,EISDIR,ENOTEMPTY -e '
    my $dir = "/tmp/nanami-dpkg-paths";
    mkdir $dir or die "mkdir: $!";
    rename "$dir/missing", "$dir/destination" and die "missing rename succeeded";
    $! == ENOENT or die "missing rename errno: $!";
    open my $file, ">", "$dir/file" or die "create: $!";
    print {$file} "preserve\n";
    close $file or die "close: $!";
    rmdir "$dir/file" and die "rmdir removed file";
    $! == ENOTDIR or die "rmdir file errno: $!";
    unlink $dir and die "unlink removed directory";
    $! == EISDIR or die "unlink directory errno: $!";
    rmdir $dir and die "rmdir removed nonempty directory";
    $! == ENOTEMPTY or die "rmdir nonempty errno: $!";
    unlink "$dir/file" or die "unlink file: $!";
    rmdir $dir or die "rmdir empty: $!";
'
status=0
update_start=$(date +%s)
apt -o Acquire::Languages=none -o Acquire::PDiffs=false -o Acquire::Retries=0 \
    -o Acquire::http::Timeout=20 -o Acquire::https::Timeout=20 update > /tmp/debian-apt.log 2>&1 || status=$?
cat /tmp/debian-apt.log
printf 'DEBIAN-APT-UPDATE seconds=%s\n' "$(($(date +%s) - update_start))"
test "$status" = 0
if grep -Eq 'Problem unlinking|Failed to fetch|Could not wait for server fd|Some index files failed' /tmp/debian-apt.log; then
    exit 1
fi
test -s /var/lib/apt/lists/deb.debian.org_debian_dists_trixie_InRelease
curl -4 --fail --max-time 120 --output /dev/null \
    --write-out 'DEBIAN-TCP-DOWNLOAD bytes=%{size_download} seconds=%{time_total} bytes_per_second=%{speed_download}\n' \
    https://deb.debian.org/debian/dists/trixie/main/binary-amd64/Packages.xz
status=0
install_start=$(date +%s)
script -q -e -c 'apt -y -o Acquire::Retries=0 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30 install fastfetch' /tmp/debian-install.log || status=$?
cat /tmp/debian-install.log
printf 'DEBIAN-APT-INSTALL seconds=%s\n' "$(($(date +%s) - install_start))"
test "$status" = 0
if grep -Eq 'Cannot mmap|Cannot allocate memory|Failed to fork|FATAL|error processing|returned an error' /tmp/debian-install.log; then
    exit 1
fi
test "$(dpkg-query -W -f='${Status}' fastfetch)" = 'install ok installed'
fastfetch --version
ldconfig -i > /tmp/debian-ldconfig.log 2>&1
cat /tmp/debian-ldconfig.log
if grep -Eq 'Cannot mmap|Cannot allocate memory|Failed to fork|FATAL' /tmp/debian-ldconfig.log; then
    exit 1
fi
for iteration in 1 2 3 4 5 6 7 8; do
    /bin/sh -c /bin/true
done
printf 'DEBIAN-TOOLS-PASS\n'

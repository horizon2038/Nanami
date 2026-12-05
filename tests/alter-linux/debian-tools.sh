#!/bin/sh
# Real Debian programs; run only in a disposable, networked test VM.
if test "${1:-}" = --interactive-install; then
    status=0
    script -q -e -c 'apt -y --reinstall install fastfetch libyyjson0' /tmp/debian-install-tty.log || status=$?
    if grep -Eq 'Cannot mmap|Cannot allocate memory|Failed to fork|FATAL|error processing|returned an error' /tmp/debian-install-tty.log; then
        status=1
    fi
    exit "$status"
fi
exec > /tmp/debian-tools.log 2>&1
set -eux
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

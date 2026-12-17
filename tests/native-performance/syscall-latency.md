# Raw syscall latency on x86-64

Use a dedicated test disk and an unmodified x86-64 Linux kernel with built-in
initramfs, serial, UNIX sockets and epoll support. Build the executable once
and reuse the same bytes on every guest. The reference launcher creates a
temporary newc archive without requiring root or a Linux installation.

```sh
gcc -O2 -std=gnu11 -Wall -Wextra -Werror -static -no-pie \
    tests/alter-linux/syscall-latency.c -o syscall-latency
python3 -c 'from pathlib import Path; Path("latency.dat").write_bytes(b"N" * 65536)'
python3 tests/native-performance/syscall_latency.py --kernel "$KERNEL" \
    --accel kvm --cpus 8 10 12 14 --helpers 2 --guest-cpu 0 --executable syscall-latency \
    --fixture latency.dat --out linux-kvm-1
```

Select CPU IDs appropriate for the host. Match the pinning, 4 GiB memory,
vCPU count and QEMU CPU model on both systems. Use host for KVM and max
for TCG. Collect at least two fresh boots for each system and accelerator.

The launcher starts Linux paused, pins each vCPU thread by its QMP thread
ID and resumes the VM. Linux init sets its own affinity to the requested
guest CPU. Use one socket, four cores and one thread per core on both VMs.
The executable checks the APIC ID before and after each case, outside the
timed interval. Keep vCPU assignments identical across runs.

For the dedicated Nanami benchmark image, use a copy of the boot list
with `@fork-local 4` replaced by `@placement 4 0` to keep priority-4 tasks
on guest CPU 0. Retain the normal boot policy in production. Install both
files in the Debian rootfs under `/usr/local/bin`. Run
`BENCH_GUEST_CPU=0 /usr/local/bin/syscall-latency` in the Debian bundle
with both `--mode isolated` and `--mode utd` and save stdout. Check exit
status 0 and the final pass marker. Boot each run from its own snapshot.
The file tests include filesystem implementation costs. Record the actual
backing in the metadata since the Linux reference uses an initramfs.

Supply a JSON object describing revisions, kernel and binary hashes, QEMU
settings, CPU placement and backing stores. Compare each accelerator separately.

```sh
python3 tests/native-performance/compare_syscalls.py \
    --metadata metadata.json --output syscall-benchmark.json \
    --kvm-linux linux-kvm-*/serial.log --tcg-linux linux-tcg-*/serial.log \
    --kvm-isolated isolated-kvm-*/stdout --tcg-isolated isolated-tcg-*/stdout \
    --kvm-utd utd-kvm-*/stdout --tcg-utd utd-tcg-*/stdout
```

Each case warms up 48 times. LFENCE and RDTSC bracket one raw syscall.
The clock case explicitly issues a syscall. Setup, validation, restoring
the socket or mapping, and child reaping happen outside the interval.
`fork_parent` ends on return to the parent. The mmap cases exclude first
touch. `timer_floor` measures an empty bracket. No floor is subtracted.

TSC measurements include preemption and guest scheduling. The conversion
to nanoseconds uses the guest monotonic clock over the entire run.
Median and tail values use nearest ranks within a boot. The comparison
uses the median of the per-boot medians. Values
above one in `utd_over_linux` indicate higher latency on UtD. Inspect
individual boots and the timer floor before interpreting small differences.

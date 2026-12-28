# Web Workers in the Debian desktop

Debian Chromium and Surf can both keep four JavaScript workers alive on
a four-vCPU guest. When a process had already created its first helper,
Alpha's default assignment often gave two of the next four workers the
same CPU. [Per-creator placement](../../docs/architecture.md#supervised-linux-cpu-affinity) lets a
later pool use all four CPUs when its creator waits.

## Reproduction

Follow [the browser test](../alter-linux/README.md#one-and-four-web-workers).
Use the default isolated mode, UID 1000, a fresh 1920×1080 Xfce desktop
in F11 fullscreen and the [pinned KVM configuration](alter-isolated-smp.md#reproduction).
Use Chromium `156.0.8078.159-1~deb13u1` and Surf
`2.1+git20250419-1` with WebKitGTK `2.54.5-1~deb13u1`.
Serve the page over HTTP on the local host. Launch one browser with the
page as its URL, wait for `/parallel/done`, close it with Alt+F4 and wait
for exit before starting the other. Keep the browser in the foreground
at its initial window size.

Use both the VirtIO display-only device and VirtIO Venus. For each mode,
collect three boots per configuration. Alternate the browser order. Use
one vCPU as the control and four to test parallel execution. Keep the
guest archive and test page fixed across builds.

Each worker applies 640 diffusion steps on its grid or grids. The page
checks all four grid sums before taking the next measurement. The total
work is the same with one and four workers. Times are in milliseconds
from the first post to receipt of all results. Each browser run reports
seven measurement pairs. Take the median of the per-boot medians. Divide
the one-worker time by the four-worker time to estimate the speedup for
the same browser, display and build. Check the CPU count with QEMU and
`nproc`. Surf can report four logical CPUs to the page even on one vCPU.

## After warmup

Use `/parallel#steady`. Wait five seconds, run eight warmup pairs, then
measure seven pairs without updating the on-screen table. The measured
rounds alternate which worker count goes first.

## Immediately after launch

Open `/parallel` with no fragment. This starts as soon as the page loads,
runs two warmup pairs and adds a row after each measured pair. Layout
and paint can overlap the next pair. Run the same CPU and display
combinations. Report this series separately from the steady case because
page startup and paint can overlap the measurement.

## CPU placement

Open `/parallel#inspect` to retain the workers for a minute, then
[inspect their assigned CPUs](../alter-linux/README.md#one-and-four-web-workers).
This samples the workers while they are idle. It cannot establish how
much CPU time each received or where each worker ran during every
iteration. The [native pool test](syscall-latency.md#parallel-computation-after-a-syscall-burst)
samples the APIC ID inside the worker.

## Two browser windows in 4 GiB

Run [both browsers](../alter-linux/README.md#two-browsers-on-one-desktop)
in the same Xfce session, with the versions above, four KVM vCPUs and
4 GiB guest RAM. Each run starts in a fresh desktop, in isolated mode.
Reverse the launch order and repeat on both display devices. Keep this
memory check separate from the single-browser timings.

Record `MemFree` from `/proc/meminfo` and convert KiB to MiB. Sample
after both X11 titles match `Nanami-Interactive-Ready` for `/latency`
or `Workers complete` for `/workers`, before either window closes. These
are snapshots. Peak usage and the order of individual allocations vary.
Both browsers stay open but their worker groups can run at different times.

Check both windows' pixels and two clean exits. For navigation, require
two requests to `/latency/second`. On the worker page each browser must
receive 36 replies and draw 32 images. Require two `/workers/done`
requests.

### After more than 16,000 thread launches

Repeat the Chromium-first cases above. Before opening
either window, run [thread-burst](../alter-linux/README.md#large-thread-groups)
and [thread-clock](../alter-linux/thread-clock.c) from the same desktop.
Build for x86-64 with the following options.

```sh
cc -std=gnu11 -O2 -Wall -Wextra -Werror -pthread -static -no-pie \
    -DTHREAD_COUNT=192 -DTHREAD_ROUNDS=88 thread-burst.c -o churn
cc -std=gnu11 -O2 -Wall -Wextra -Werror -pthread thread-clock.c -o thread-clock
./churn --measure
sh -c 'echo $$'
./thread-clock
```

Check all 88 rounds and both pass markers. The short-lived shell and
both browser PIDs should be above 65,535. A fresh desktop for each case
keeps the workload the same. Check that the busy thread accrues CPU time
during its 300 ms loop and its parent accrues little while blocked.
Run the same navigation, worker and clean-exit checks as above.

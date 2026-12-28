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

Compare the runtime at `7ba0f587` (A) and `c4855fbb` (B). The guest
archive and Alter executable stayed the same. Only Alpha changed in
the boot archive. Use VirtIO display only and then VirtIO Venus with
the host's Intel GPU. In each display mode, collect three boots per
configuration. Start Chromium first on the first and third four-vCPU
boots and Surf first on the second. Reverse that order on one vCPU.
The one-vCPU control uses A. The new worker selection is inactive on
one CPU.

Each worker applies 640 diffusion steps on its grid or grids. The page
checks all four grid sums before taking the next measurement. The total
work is the same with one and four workers. Times are in milliseconds
from the first post to receipt of all results. Each browser run reports
seven measurement pairs after warmup. Each cell below is the median of
three per-boot medians. Speedup divides the one-worker median by the
four-worker median for the same version and machine. The CPU count is
from QEMU and `nproc`. Surf reported four logical CPUs to the page even
on one vCPU.

## After warmup

Use `/parallel#steady`. Wait five seconds, run eight warmup pairs, then
measure seven pairs without updating the on-screen table. The measured
rounds alternate which worker count goes first. For each display mode
the boot order was A4, B4, A1, B4, A4, A1, A4, B4, A1. The digit gives
the vCPU count.

| Display | Browser | vCPUs | Alpha | 1 worker | 4 workers | Speedup | 4-worker median by boot |
| --- | --- | ---: | :---: | ---: | ---: | ---: | --- |
| VirtIO | Chromium | 1 | A | 156.7 | 170.1 | 0.92× | 170.1, 165.9, 176.6 |
| VirtIO | Chromium | 4 | A | 135.8 | 75.8 | 1.79× | 75.8, 78.0, 75.5 |
| VirtIO | Chromium | 4 | B | 135.8 | 55.7 | 2.44× | 55.7, 56.0, 53.0 |
| VirtIO | Surf | 1 | A | 76.0 | 75.0 | 1.01× | 75.0, 80.0, 75.0 |
| VirtIO | Surf | 4 | A | 76.0 | 44.0 | 1.73× | 44.0, 44.0, 45.0 |
| VirtIO | Surf | 4 | B | 76.0 | 38.0 | 2.00× | 32.0, 38.0, 43.0 |
| Venus | Chromium | 1 | A | 173.8 | 166.3 | 1.05× | 166.1, 178.3, 166.3 |
| Venus | Chromium | 4 | A | 140.9 | 80.5 | 1.75× | 82.3, 80.5, 79.0 |
| Venus | Chromium | 4 | B | 135.6 | 55.2 | 2.46× | 55.2, 55.6, 53.8 |
| Venus | Surf | 1 | A | 81.0 | 82.0 | 0.99× | 86.0, 81.0, 82.0 |
| Venus | Surf | 4 | A | 76.0 | 49.0 | 1.55× | 50.0, 49.0, 46.0 |
| Venus | Surf | 4 | B | 80.0 | 33.0 | 2.42× | 33.0, 39.0, 33.0 |

The four-worker elapsed time on four vCPUs fell by 26.5% for Chromium
and 13.6% for Surf on the display-only device. With Venus it fell by
31.4% and 32.7%, respectively. One worker with Venus on four vCPUs
took 3.8% less time in Chromium and 5.3% more time in Surf. The
within-browser speedup includes both effects. These percentages
describe this computation on this host. They do not predict the time
to load or render a website.

## Immediately after launch

Open `/parallel` with no fragment. This starts as soon as the page loads,
runs two warmup pairs and adds a row after each measured pair. Layout
and paint can overlap the next pair. Run the same CPU and display
combinations as above. The A boots came first in the order A4, A1, A1,
A4, A4, A1 per display mode, followed by three B4 boots per mode.
The original version of the page omitted the `mode` field from the
report. Both versions use the same diffusion and measurement functions.

| Display | Browser | vCPUs | Alpha | 1 worker | 4 workers | Speedup | 4-worker median by boot |
| --- | --- | ---: | :---: | ---: | ---: | ---: | --- |
| VirtIO | Chromium | 1 | A | 187.4 | 180.8 | 1.04× | 177.4, 183.3, 180.8 |
| VirtIO | Chromium | 4 | A | 155.8 | 92.8 | 1.68× | 95.2, 92.8, 88.6 |
| VirtIO | Chromium | 4 | B | 140.8 | 59.2 | 2.38× | 66.3, 59.2, 56.7 |
| VirtIO | Surf | 1 | A | 110.0 | 121.0 | 0.91× | 197.0, 121.0, 112.0 |
| VirtIO | Surf | 4 | A | 85.0 | 51.0 | 1.67× | 53.0, 51.0, 48.0 |
| VirtIO | Surf | 4 | B | 96.0 | 37.0 | 2.59× | 41.0, 37.0, 36.0 |
| Venus | Chromium | 1 | A | 166.0 | 167.0 | 0.99× | 165.8, 171.9, 167.0 |
| Venus | Chromium | 4 | A | 161.7 | 92.0 | 1.76× | 91.7, 92.2, 92.0 |
| Venus | Chromium | 4 | B | 151.4 | 70.3 | 2.15× | 70.3, 75.7, 59.8 |
| Venus | Surf | 1 | A | 215.0 | 130.0 | 1.65× | 145.0, 130.0, 97.0 |
| Venus | Surf | 4 | A | 118.0 | 95.0 | 1.24× | 95.0, 119.0, 85.0 |
| Venus | Surf | 4 | B | 109.0 | 43.0 | 2.53× | 172.0, 43.0, 35.0 |

The first four-vCPU Venus boot on B took 172 ms for Surf with four
workers. The other two took 43 and 35 ms. Even the one-vCPU control
reports an apparent 1.65× speedup in Surf with Venus, where all four
workers share one CPU. The one-worker medians in that control were
111, 215 and 237 ms. These results show how much startup noise can
affect the ratio. Use the warm measurements above to compare worker
placement. With the display-only device, Surf's one-worker median
rose from 85 to 96 ms at startup on four vCPUs.

## CPU placement

Open `/parallel#inspect` to retain the workers for a minute, then
[inspect their assigned CPUs](../alter-linux/README.md#one-and-four-web-workers).
For an earlier check the page kept them alive for 40 seconds. These
assignments come from one full set of four thread records per browser
on the display-only device, in thread ID order.

| Browser | A | B |
| --- | --- | --- |
| Chromium | 1, 2, 3, 1 | 3, 1, 2, 0 |
| Surf | 3, 1, 2, 3 | 3, 0, 1, 2 |

This samples the workers while they are idle. It cannot establish how
much CPU time each received or where each worker ran during every
iteration. The [native pool test](syscall-latency.md#parallel-computation-after-a-syscall-burst)
samples the APIC ID inside the worker.

## Two browser windows in 4 GiB

Run [both browsers](../alter-linux/README.md#two-browsers-on-one-desktop)
in the same Xfce session, with the versions above, four KVM vCPUs and
4 GiB guest RAM. Each run starts in a fresh desktop, in isolated mode.
There is one run per combination here. The test did not pin vCPUs.

The table shows `MemFree` from `/proc/meminfo`, converted to MiB. Sample
after both X11 titles match `Nanami-Interactive-Ready` for `/latency`
or `Workers complete` for `/workers`, before either window closes. These
are snapshots. Peak usage and the order of individual allocations vary.
Both browsers stay open but their worker groups can run at different times.

| First browser | Device | /latency before | /latency after | /workers before | /workers after |
| --- | --- | ---: | ---: | ---: | ---: |
| Chromium | Venus | 627.4 | 1,140.9 | Fork failed | 518.9 |
| Chromium | VirtIO | 669.3 | 1,156.7 | Web process exited | 567.8 |
| Surf | Venus | — | 876.8 | — | 493.7 |
| Surf | VirtIO | — | 919.4 | — | 530.0 |

Both images already included `24466070`, which lets one large executable
coexist with the normal library cache when there is enough RAM.
`ade494f5` reduced the management memory for sealed threads sharing a VM.
The Alter binary was identical. Before this change, the Chromium fork on
Venus reported zero free pages and the VirtIO run sampled 1,036 KiB free
just before the WebKit process crashed. The reverse order was tested only
after the change.

All eight runs after the change verified both windows’ pixels and two
clean exits. For the navigation page the server recorded two requests to
`/latency/second`. For the worker page each browser returned 36 replies
and rendered 32 images. The server recorded two `/workers/done` requests.

### After more than 16,000 thread launches

Use the test sources at `a481a4a0` with the runtime at `e8e5d158`.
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
keeps the thread workload the same. These are single runs. The CPU times
in milliseconds are for the 300 ms busy thread and its waiting parent.

| Page | Device | Shell | Chromium | Surf | Busy | Waiting |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| /latency | Venus | 66272 | 66277 | 66463 | 300.119 | 0.077 |
| /latency | VirtIO | 66260 | 66265 | 66435 | 300.102 | 0.078 |
| /workers | Venus | 66272 | 66277 | 66455 | 300.105 | 0.126 |
| /workers | VirtIO | 66260 | 66265 | 66434 | 300.128 | 0.101 |

Each run created and joined 16,896 pthreads and waited for 88 fork/exec
children before reading a peer's CPU clock. The navigation runs verified
the two page changes. Both worker runs verified the colors and completion
messages from both browsers. All eight browser processes exited cleanly.

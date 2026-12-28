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

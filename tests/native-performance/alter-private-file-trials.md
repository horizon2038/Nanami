# Rejected private file-paging trials

Following the mmap stage diagnosis, a user-level pager retained open POSIX
descriptions, initialized private pages on demand and covered checked copies,
protection, fork/COW, EOF, remap and cleanup. No Kernel/ABI changes were made.
The native glibc trials exercised private content, protection and shared-VM
threads, but their timing results did not justify enabling this implementation.
The prototype was removed from production sources, not left behind an opt-in.
Source/patch backups, exact trial ELFs, logs and injection scripts remain in
`out/private-file-sLhZLX/`.

Each row below is one normal VM with three stock Surf launches, using the same
rootfs, Kernel, Alpha and Booter. HTTP/JavaScript, subsequent HTTPS and cleanup
checks pass in each timing pilot. There are no profilers or concurrent builds.
These pilots are not an interleaved statistical proof; they are sufficient to
reject these variants as demonstrated startup improvements.

| Median elapsed seconds | Window | HTTP/JS document |
| --- | ---: | ---: |
| Existing private snapshot policy, fresh control | 10.225 | 21.980 |
| 4-KiB demand pages for files at least 8 MiB | 13.528 | 31.126 |
| 16-KiB forward clusters | 11.260 | 25.518 |
| Only large uncached initial reservations delayed | 12.244 | 24.647 |
| 4-MiB clusters and contiguous owned-range release | 10.257 | 22.999 |

The 4-KiB/16-KiB versions reduced retained RAM, but traded eager initialization
for more read/initialization RPCs and small page backing. The largest cluster
used existing huge pages and approached the control's window latency, without
improving document readiness. A source-sharing/cache strategy needs separate
evidence; none is claimed here. The independent, compatible shared-page
[protection batching](file-page-protection.md) is retained and measured separately.

# Rejected cached-file continuation trial

The existing continuation handles private R/RX whole-file mappings above the
64-MiB snapshot cache budget. This trial also yielded cold cache fills larger
than 8 MiB, retaining the existing RAM allocation/copy/seal/alias policy.
Pending sources were hidden and pinned within the same cache budget. Independent
waiters shared one builder; cancellation and failed publication released their
references. Allocation, final sealing and snapshot aliasing were still whole
operations, so the trial did not bound every service step or eliminate copies.

The extension is **removed**, including its switch, builder, cache pins and
controller branches. It did not improve Surf's window endpoint. The retained
production changes instead preserve disjoint page-view leases after successful
sole-VM deferred mappings, and check the existing worker-health deadline from
busy IPC dispatch as well as alarm notifications. They add no Kernel changes,
idle polling, fixed sleeps, package changes or snapshot-budget increase.

## Method

Each comparison runs baseline/candidate/candidate/baseline, three stock Surf
launches per fresh four-CPU, 4-GiB x86_64 TCG VM. Only one owned verification
image is reused; executable injection occurs between completed snapshot VMs.
No other VM, build, test or profiler runs during timing. Every launch checks
HTTP/JavaScript callback and title, HTTPS, EWMH replies and process cleanup.
Both sequences pass all twelve launches; failed attempts are not replaced.

The unchanged Kernel is
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`;
Booter, embedding the same user Alpha, is
`b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6`.
The exact observer is
`7afca8c2c5698cff9040adb16285a03d7b3967a5b0152861df6bb16c6ae04e4d`.

## First comparison

Baseline Alter: `e4a0d1f9aae245879ff571be7a90948083a5d825a3991a7cab817858fd4d8114`.
Trial: `2bb651d2bf1b0cd5a573595240150155e84b770868cc5260ec9e01f652648f73`.
The trial used 2-MiB cached read pieces and did not yet retain the deferred
mapping's original disjoint-page-view proof.

| Median, six launches each | Baseline | Trial |
| --- | ---: | ---: |
| Window | 12.562620 s | 13.050282 s |
| Launch to first ping | 14.749202 s | 15.742503 s |
| Document / JavaScript title | 25.439218 s | 26.779196 s |
| HTTPS title | 2.636118 s | 2.864196 s |
| Loaded ping, 60 replies each | 3.7755 ms | 3.9390 ms |

Window/document medians regress 3.88%/5.27%. An isolated sparse 32-MiB mapping
did allow more sibling dispatch between reads, but that was not a browser gain.

## Refined comparison

Both variants retain disjoint views and check busy-dispatch worker health.
The trial retains the existing provider's 4-MiB read quantum, avoiding extra
RPCs that do not bound the whole allocation/seal/alias stages.

Off: `35c6eedb33707323a5631adb0147d9fb4a9690597d161b069c270badc8d6cdf1`.
On: `30ddc2e7762703b4beca9771eceb43291a7a6422f42705978c39fc67734c045c`.

| Median, six launches each | Off | On |
| --- | ---: | ---: |
| Window | 11.517579 s | 11.690299 s |
| Launch to first ping | 13.533041 s | 12.974579 s |
| Document / JavaScript title | 24.040845 s | 22.373102 s |
| HTTPS title | 2.315651 s | 2.386968 s |
| Initial ping | 1,635.3025 ms | 1,428.9410 ms |
| Loaded ping, 60 replies each | 4.4645 ms | 4.6160 ms |
| HTTPS ping | 53.5435 ms | 70.0695 ms |

Window samples, in VM/launch order:

- Off: 12.909182 / 12.452245 / 11.006488 / 9.861594 / 12.028669 / 10.978558 s.
- On: 11.223814 / 12.543280 / 12.764080 / 12.042194 / 11.338403 / 10.711274 s.

Document samples:

- Off: 23.891133 / 25.637433 / 23.107656 / 29.453101 / 24.190556 / 23.553182 s.
- On: 22.528701 / 22.094611 / 27.679292 / 22.217502 / 22.092205 / 24.166087 s.

Document time improves 6.94%, but window/HTTPS regress 1.50%/3.08%; loaded and
HTTPS reply medians also worsen. These noisy TCG comparisons do not establish
a general browser improvement, painted-frame latency, real-hardware speed or
commercial-OS parity. Removing the extension avoids adding a second pending
cache ownership subsystem and permanent cache metadata for that tradeoff.

Raw logs, aggregate script/results and the rejected source patch are retained
under `out/vm-peers-8t4X3i/`. Obsolete generated executable variants and build
caches can be retired after their producers finish; user images, USB media and
recovery metadata are not cleanup targets.

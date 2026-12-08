# Rejected snapshot-population borrow trial

A separate diagnostic run of stock Surf used the existing opt-in
`NANAMI_ALTER_PROFILE=1` Userland profiler, with no Kernel change. Between two
explicit child-exit flushes, the largest recorded inclusive local tick totals
included mmap (2935 calls,2926362000 ticks), memory-fault repair (3246,
1225831000), post-dispatch work (56294,732241000), shmat (10,651354000),
continuations (109,553997000) and shmdt (9,406533000).

These are diagnostic rankings, not calibrated CPU time or normal elapsed
results. Totals are global across guests; trigger PIDs identify flushes, not
attribution. Service calls include descheduling. The begin-exit's post-dispatch
tail can enter the following flush, and the final boundary follows browser
parent wait, not complete WebKit descendant cleanup. Fault/post-dispatch work
is absent from the earlier syscall-scope ledger; the two captures must not be
added together or treated as before/after samples. Every profile/event row in
the selected flush span parses. Raw serial, boundary PIDs95/136, analysis and
guest guards are retained under `event-path-profile-*` and
`/private/tmp/nsp-9l82uczc`. The diagnostic producer was collected successfully,
and both normal Alter and its original session were restored with exact readback.

## Rejected experiment

Snapshot population already resolves current target authorization and ownership
before mapping a bounded window. Its loop previously resolved the memory owner,
PID and VM again for each eligible page, including a second mutable lookup
after Frame/reference validation. The trial borrowed the current mutable VM
and a read-only physical-page lookup from disjoint ProcessManager fields once.

The lookup contained only a borrowed ownership index and the resolved owner.
Its lifetime prevents manager mutation, owner retargeting, node recycling or
process removal through that manager. It caches no Frame, permissions, count,
bucket position or authority. Fallback point queries still resolve the current
exact allocation. The existing optional range snapshot, per-page current rights,
deferred/uncertain flags, refcounts, pool-Frame identity, page-table readiness,
COW write stripping, MAP order and uncertainty publication remain unchanged.
No payload copy, heap buffer, persistent field, index, capacity or Kernel call
was added or removed. Only redundant metadata lookups were removed. The trial
passed768/793 Release checks on ARM/x86, both Alpha builds, x86 Booter and the
actual guest file-mapping fixture. Initial population used one immutable VM
lookup and one mutable borrow for64/512 pages, including point fallback.

This was not sufficient evidence to ship it. Two ordinary application cohorts
show worse latency, including after reversing execution order. The runtime
change and its paired-borrow API/test were withdrawn; source and binaries are
restored to the preceding normal build. The rejected patch is archived under
`out/vm-peers-8t4X3i/populate-borrow-rejected-trial.patch`.

## Ordinary application evidence

Each cohort uses four isolated, uninstrumented4-CPU/4-GiB x86 TCG snapshot VMs,
three stock Surf launches each. The first runs old/new/new/old and confirmation
new/old/old/new. No build, test, profiler or second VM overlaps normal elapsed
runs. All24 HTTP/JavaScript/title/HTTPS, EWMH-ping and browser-parent wait checks
pass. Each variant has six launches from two VMs per cohort, not six independent
boots. Normal Alter, script, Xorg settings, archive and Kernel are identical;
only the embedded Alpha changes, with exact Booter readback before each boot.

| Median, ms | First old | First trial | Reverse old | Reverse trial |
| --- | ---: | ---: | ---: | ---: |
| Window | 5422.930 | 5459.771 | 5417.431 | 5522.766 |
| First ping since launch | 5951.694 | 5988.927 | 5961.732 | 6085.261 |
| Document | 10598.378 | 10581.474 | 10512.867 | 10594.307 |
| HTTPS | 1447.422 | 1494.347 | 1467.328 | 1537.287 |
| Initial event-loop RTT | 481.621 | 432.371 | 409.544 | 377.613 |
| Loaded RTT,60 samples each | 3.508 | 3.943 | 3.565 | 3.817 |
| Post-HTTPS RTT | 20.754 | 63.207 | 22.949 | 27.407 |

Loaded maxima are7.085/16.699 and9.877/7.886 ms; post-HTTPS maxima112.182/114.959
and48.547/61.871. All samples remain in both raw JSON files, including adverse
results. These noisy observations do not identify the machine-level cause or
prove a real-hardware regression, but they do not justify accepting a purported
optimization. Reduced lookup counts alone are not practical performance proof.

## Regression checks

After withdrawing the runtime change, single-threaded Release suites pass767 tests on AArch64 and792 on
x86_64/Rosetta, with11 existing opt-in tests ignored per architecture:
VM-index76, core-process402, private pages209, copy windows24, shared zero4
and physical memory52/77. The independent population failure regression remains;
the trial-only paired-borrow test does not.

The retained test exercises the production handler's successful population and MAP failure
before/after publication at the first, seventeenth and last page. It runs with
both range collection and forced point fallback, preserving exact allocation
fields, initial reference counts, PTE prefix, deferred suffix and uncertainty.
An uncertain retry is refused and ordinary release removes the retained PTEs
and backing metadata. The same test also passes the existing512-page wide configuration; shared zero
aliases keep their original multi-reference counts rather than assuming one.

The rejected Alpha grew248 bytes,1823352 ->1823600; its Booter stayed7524880.
Restored normal Alpha/Booter SHA-256:
`e498d633c6672df3d37c3b9ac876f0c15fb773d51dfd7f8ac240a4f3f105cd2b` /
`4339569dc1ec0a6def7a0052c99708221c8b47ac2cbb86ac531c513e3087f4b2`.
Rejected trial:
`14e0037a1f07d19a16918b3978a7a60f05eab8e1d321395a5b61b47c35db9b3a` /
`b14beb4dd1e86147b07c630329942fabd8966d87dd37b8a8b154e38047bbfa48`.
Normal Alter remains `c475900694d418dc04c5ae18161f43c9667847dd91bf623de49dd528ce3d3c01`;
the archive and Kernel also remain unchanged. No Kernel or ABI repository Git
operations are used. Raw build, regression, native and normal browser evidence
uses `out/vm-peers-8t4X3i/populate-borrow-*`.
The restored x86 Alpha is rebuilt and byte-identical to the preceding normal
input, not merely copied under its name. All VM producers are terminal and
collected. Rejected/diagnostic ELFs and redundant scratch NVRAM copies are
retired with hashes/rebuild details in `populate-borrow-retired.txt`; one exact
post-boot NVRAM representative and all logs remain. Normal current/previous
inputs and the sole owned image are retained; no user image or USB is opened.

The next concrete target is the per-page IPC loop in anonymous memfd/SysV-shm
detach, not another unmeasured lookup shortcut. Existing Alpha range release
rejects cross-shared-object spans; its caller-local release vector continues
after independent failures and cannot replace an ordered supervised release.
A bounded service protocol must preserve object boundaries, reaper checks,
first-failure prefix, uncertainty and acknowledgements without changing the
Kernel. This direction is consistent with small-message protocol design in
[seL4's IPC tutorial](https://docs.sel4.systems/Tutorials/ipc.html) and separate
[L4Re dataspace/region-map abstractions](https://l4re.org/doc/l4re_concepts_ds_rm.html);
their APIs/fastpath conditions are not assumed to apply directly to A9N.

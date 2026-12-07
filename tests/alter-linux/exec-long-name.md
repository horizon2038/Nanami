# Long Linux executable names

`execve` must not abort after replacing the VM merely because the executable's
basename exceeds Alter's 24-byte display-name field. Only that metadata is
truncated; Linux `comm` retains its 15-byte limit and the executable pathname
remains complete in the rootfs context and `/proc/self/exe`.

`alter-task-resources` executes the production name setter for lengths 1 through
4096, including the 24/25 boundary, empty input and replacement by a shorter name.
`exec-long-name.c` additionally checks the complete executable path and `comm`
through real Debian glibc. Install it as
`/usr/bin/nanami-executable-name-longer-than-24-bytes` and execute that path
directly. Success prints `EXEC-LONG-NAME-PASS` and exits zero. The QEMU snapshot
test passed without changing the Kernel or its ABI.

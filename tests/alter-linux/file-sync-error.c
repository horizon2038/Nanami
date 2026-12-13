/* Run only on the private, fault-injected ext2 snapshot described in
 * tests/native-performance/writeback.md. A writeback failure disables
 * further writes to the mount. The exit status is the test result. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { BLOCK = 4096, FILE_BYTES = 4 * 1024 * 1024 + 17 };
#ifdef SYNC_FULL_CACHE
enum { OVERWRITE = 1024 * 1024 };
#else
enum { OVERWRITE = BLOCK };
#endif

int main(void) {
    static const char marker[] = "SYNC-ERROR-ARMED\n";
    static uint8_t update[OVERWRITE], actual[OVERWRITE];
    uint8_t original[BLOCK];
    int writer = open(SYNC_TARGET, O_RDWR | O_NOFOLLOW);
    int reader = open(SYNC_TARGET, O_RDONLY | O_NOFOLLOW);
    struct stat a, b;
    if (writer < 0 || reader < 0 || fstat(writer, &a) || fstat(reader, &b) ||
        !S_ISREG(a.st_mode) || a.st_size != FILE_BYTES ||
        a.st_ino != b.st_ino || a.st_dev != b.st_dev) return 1;
    if (pread(reader, original, BLOCK, 0) != BLOCK) return 2;
    for (unsigned i = 0; i < BLOCK; i++) {
        if (original[i] != (uint8_t)(i + (i >> 8))) return 3;
    }
    for (unsigned i = 0; i < OVERWRITE; ++i)
        update[i] = original[i % BLOCK] ^ (uint8_t)(0x75 + i / BLOCK);
    int alias = dup(reader);
#ifdef SYNC_PEER
    uint8_t peer_update[BLOCK];
    for (unsigned i = 0; i < BLOCK; ++i) peer_update[i] = original[i] ^ 0x39;
    int peer = open(SYNC_PEER, O_RDWR | O_CREAT | O_EXCL, 0600);
    if (peer < 0 || pwrite(peer, original, BLOCK, 0) != BLOCK) return 13;
#endif
    int report = open(SYNC_REPORT, O_WRONLY | O_CREAT | O_EXCL, 0600);
    if (alias < 0 || report < 0 ||
        write(report, marker, sizeof(marker) - 1) != sizeof(marker) - 1 ||
        syncfs(report)) return 4;

    /* Repeated clean syncs use the original open description. Then
     * mutate through a different open description of the same inode. */
    if (fsync(reader) || fdatasync(alias) || fsync(reader)) return 5;
#ifdef SYNC_PEER
    /* The same syncfs fenced both allocations. Leave the second file
     * dirty while the first file's data WRITE fails. */
    if (pwrite(peer, peer_update, BLOCK, 0) != BLOCK) return 14;
#endif
    if (pwrite(writer, update, OVERWRITE, 0) != OVERWRITE) return 6;
#ifdef SYNC_PERIODIC
    /* Give the ext2 timer a chance to issue the WRITE before any
     * explicit fence. Check the writeback failure log outside the VM. */
    if (sleep(3)) return 18;
#endif
#ifdef SYNC_FULL_CACHE
    /* The accepted overwrite started writeback. A wait alone must
     * observe the failed ticket before any explicit durability fence. */
    if (syscall(SYS_sync_file_range, writer, (off_t)0, (off_t)BLOCK,
                SYNC_FILE_RANGE_WAIT_BEFORE) != -1 || errno != EIO) return 19;
    if (syscall(SYS_sync_file_range, writer, (off_t)0, (off_t)BLOCK,
                SYNC_FILE_RANGE_WAIT_AFTER) != -1 || errno != EIO) return 20;
#endif
    if (fdatasync(reader) != -1 || errno != EIO) return 7;
    if (fsync(alias) != -1 || errno != EIO) return 8;
    if (fsync(writer) != -1 || errno != EIO) return 9;
    if (syncfs(report) != -1 || errno != EIO) return 10;
    if (pread(reader, actual, OVERWRITE, 0) != OVERWRITE ||
        memcmp(actual, update, OVERWRITE)) return 11;
    if (lseek(alias, 0, SEEK_CUR) || lseek(writer, 0, SEEK_CUR)) return 12;
#ifdef SYNC_PEER
    if (fsync(peer) != -1 || errno != EIO) return 15;
    memset(actual, 0, sizeof(actual));
    if (pread(peer, actual, BLOCK, 0) != BLOCK || memcmp(actual, peer_update, BLOCK)) return 16;
    if (lseek(peer, 0, SEEK_CUR)) return 17;
#endif
    return 0;
}

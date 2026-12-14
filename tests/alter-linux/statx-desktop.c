/* Linux stat ABI and the GIO query used when opening an existing desktop folder.
 * The optional report path is useful for unattended boots on a private image.
 * Build with the guest's libgio-2.0 and libgobject-2.0. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

extern void *g_file_new_for_path(const char *);
extern void *g_file_query_info(void *, const char *, int, void *, void *);
extern int g_file_info_get_file_type(void *);
extern void g_object_unref(void *);

static int query_directory(const char *path) {
    void *file = g_file_new_for_path(path);
    void *info = g_file_query_info(file, "standard::*,time::*,unix::*,access::*", 0, NULL, NULL);
    int ok = info && g_file_info_get_file_type(info) == 2; /* G_FILE_TYPE_DIRECTORY */
    if (info) g_object_unref(info);
    g_object_unref(file);
    return ok;
}

static int consistent(const struct statx *sx, const struct stat *st) {
    return (sx->stx_mask & STATX_BASIC_STATS) == STATX_BASIC_STATS &&
        sx->stx_ino == st->st_ino && sx->stx_nlink == st->st_nlink &&
        sx->stx_mode == st->st_mode && sx->stx_uid == st->st_uid && sx->stx_gid == st->st_gid &&
        sx->stx_size == (unsigned long long)st->st_size &&
        sx->stx_blocks == (unsigned long long)st->st_blocks &&
        sx->stx_blksize == (unsigned long)st->st_blksize &&
        sx->stx_atime.tv_sec == st->st_atim.tv_sec && sx->stx_atime.tv_nsec == st->st_atim.tv_nsec &&
        sx->stx_ctime.tv_sec == st->st_ctim.tv_sec && sx->stx_ctime.tv_nsec == st->st_ctim.tv_nsec &&
        sx->stx_mtime.tv_sec == st->st_mtim.tv_sec && sx->stx_mtime.tv_nsec == st->st_mtim.tv_nsec;
}

static int check(FILE *report, const char *path) {
    struct statx name, handle;
    struct stat st, fst;
    int fd = open(path, O_RDONLY);
    if (fd < 0 || statx(AT_FDCWD, path, 0, STATX_BASIC_STATS, &name) ||
        statx(fd, "", AT_EMPTY_PATH, STATX_BASIC_STATS, &handle) ||
        stat(path, &st) || fstat(fd, &fst) || close(fd)) return 0;
    fprintf(report, "path=%s mask=%x fd_mask=%x uid=%u gid=%u atime=%lld mtime=%lld ctime=%lld blocks=%llu\n",
            path, name.stx_mask, handle.stx_mask, name.stx_uid, name.stx_gid,
            (long long)name.stx_atime.tv_sec, (long long)name.stx_mtime.tv_sec,
            (long long)name.stx_ctime.tv_sec, (unsigned long long)name.stx_blocks);
    return consistent(&name, &st) && consistent(&handle, &st) && consistent(&name, &fst);
}

int main(int argc, char **argv) {
    char folder[] = "/tmp/desktop-XXXXXX";
    if (!mkdtemp(folder)) return 1;
#ifdef STAT_REPORT
    FILE *report = fopen(STAT_REPORT, "wx");
#else
    FILE *report = stdout;
#endif
    if (!report) return 2;
    int directory = check(report, folder);
    int regular = check(report, argc > 1 ? argv[1] : argv[0]);
    int gio = query_directory(folder);
    fprintf(report, "folder=%d file=%d gio=%d\n", directory, regular, gio);
    if (rmdir(folder)) return 3;
    int ok = directory && regular && gio;
    fprintf(report, "DESKTOP-STAT-%s\n", ok ? "PASS" : "FAIL");
    if (fflush(report)) return 4;
#ifdef STAT_REPORT
    if (fsync(fileno(report)) || fclose(report)) return 5;
#endif
    return ok ? 0 : 6;
}

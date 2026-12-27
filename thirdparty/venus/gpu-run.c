/* Session leader for Alter/Linux. Only the virtual display master may
 * bind the native provider. The child sees normal Linux DRM devices. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <unistd.h>

#define NANAMI_BIND_GPU _IO('N', 0x76)

int main(int argc, char **argv)
{
    const char *icd = "/usr/share/vulkan/icd.d/virtio_icd.json";
    int first = 1;
    if (argc > 2 && !strcmp(argv[1], "--icd")) {
        icd = argv[2];
        first = 3;
    }
    if (first >= argc || icd[0] != '/' || strchr(icd, ':')) {
        fprintf(stderr, "usage: %s [--icd /path/to/venus.json] program [args...]\n", argv[0]);
        return 2;
    }
    if (access(icd, R_OK) || setenv("VK_DRIVER_FILES", icd, 1) ||
        setenv("VK_ICD_FILENAMES", icd, 1) || unsetenv("VN_DEBUG")) {
        perror(icd);
        return 1;
    }
    int master = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    if (master < 0 || ioctl(master, NANAMI_BIND_GPU, 0)) {
        perror("Nanami GPU service unavailable");
        return 1;
    }
    pid_t child = fork();
    if (child < 0) {
        perror("fork");
        return 1;
    }
    if (!child) {
        close(master);
        execvp(argv[first], argv + first);
        perror(argv[first]);
        _exit(127);
    }
    int status;
    while (waitpid(child, &status, 0) == -1) {
        if (errno == EINTR) continue;
        perror("waitpid");
        return 1;
    }
    close(master);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
}

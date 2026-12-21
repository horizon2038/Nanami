// Minimal Linux initramfs. Both platforms run the same agent from the same disk.
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/module.h>
#include <net/if.h>
#include <arpa/inet.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(expr) do { if ((expr) < 0) { perror(#expr); for (;;) pause(); } } while (0)

static void module(const char *path) {
    int fd = open(path, O_RDONLY);
    CHECK(fd);
    CHECK(syscall(SYS_finit_module, fd, "", MODULE_INIT_COMPRESSED_FILE));
    close(fd);
}

static void configure_network(void) {
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    CHECK(fd);
    struct ifreq ifr = {.ifr_name = "eth0"};
    struct sockaddr_in ip = {.sin_family = AF_INET};
    ip.sin_addr.s_addr = inet_addr("10.0.2.15");
    memcpy(&ifr.ifr_addr, &ip, sizeof(ip));
    CHECK(ioctl(fd, SIOCSIFADDR, &ifr));
    ip.sin_addr.s_addr = inet_addr("255.255.255.0");
    memcpy(&ifr.ifr_netmask, &ip, sizeof(ip));
    CHECK(ioctl(fd, SIOCSIFNETMASK, &ifr));
    const char *devices[] = {"eth0", "lo"};
    for (int i = 0; i < 2; i++) {
        strcpy(ifr.ifr_name, devices[i]);
        CHECK(ioctl(fd, SIOCGIFFLAGS, &ifr));
        ifr.ifr_flags |= IFF_UP;
        CHECK(ioctl(fd, SIOCSIFFLAGS, &ifr));
    }
    close(fd);
}

int main(void) {
    CHECK(mount("devtmpfs", "/dev", "devtmpfs", 0, NULL));
    module("/libahci.ko.zst");
    module("/ahci.ko.zst");
    for (int i = 0; i < 200 && access("/dev/sda2", F_OK); ++i) usleep(50000);
    CHECK(mount("/dev/sda2", "/disk", "ext2", MS_NOATIME, NULL));
    configure_network();
    CHECK(chdir("/disk/alter/linux/debian/rootfs"));
    CHECK(mount("/dev", "dev", NULL, MS_BIND, NULL));
    CHECK(mount("proc", "proc", "proc", 0, NULL));
    CHECK(mount("sysfs", "sys", "sysfs", 0, NULL));
    CHECK(chroot("."));
    CHECK(chdir("/"));
    CHECK(execl("/usr/local/bin/measure", "/usr/local/bin/measure", NULL));
    return 1;
}

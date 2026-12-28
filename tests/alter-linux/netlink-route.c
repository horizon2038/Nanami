// Exercise route dumps on a blocking socket, including per-call nonblocking IO.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/if.h>
#include <linux/rtnetlink.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "netlink-route:%d %s (errno %d)\n", __LINE__, #expr, errno); \
    _exit(1); \
} } while (0)

static void check_empty(int fd) {
    char ch;
    CHECK(recv(fd, &ch, 1, MSG_DONTWAIT) == -1 && errno == EAGAIN);
    struct pollfd p = { .fd = fd, .events = POLLIN };
    CHECK(poll(&p, 1, 0) == 0);
}

static int dump(int fd, unsigned type, unsigned seq) {
    int online = 0;
    struct {
        struct nlmsghdr hdr;
        struct rtgenmsg body;
    } request = {
        .hdr = { .nlmsg_type = type, .nlmsg_len = NLMSG_LENGTH(sizeof(struct rtgenmsg)),
                 .nlmsg_flags = NLM_F_REQUEST | NLM_F_DUMP, .nlmsg_seq = seq },
        .body = { .rtgen_family = AF_UNSPEC }
    };
    const struct sockaddr_nl kernel = { .nl_family = AF_NETLINK };
    CHECK(sendto(fd, &request, request.hdr.nlmsg_len, 0, (const struct sockaddr *)&kernel,
                 sizeof(kernel)) == (ssize_t)request.hdr.nlmsg_len);
    struct pollfd p = { .fd = fd, .events = POLLIN };
    CHECK(poll(&p, 1, 1000) == 1 && (p.revents & POLLIN));
    struct nlmsghdr header;
    ssize_t total = recv(fd, &header, sizeof(header), MSG_PEEK | MSG_TRUNC);
    CHECK(total > (ssize_t)sizeof(header) && header.nlmsg_seq == seq);
    CHECK(header.nlmsg_type == (type == RTM_GETLINK ? RTM_NEWLINK : RTM_NEWADDR));
    struct iovec iov[] = { { &header, 4 }, { (char *)&header + 4, sizeof(header) - 4 } };
    struct msghdr msg = { .msg_iov = iov, .msg_iovlen = 2 };
    memset(&header, 0, sizeof(header));
    CHECK(recvmsg(fd, &msg, MSG_PEEK) == (ssize_t)sizeof(header));
    CHECK((msg.msg_flags & MSG_TRUNC) && header.nlmsg_seq == seq && !msg.msg_controllen);
    _Alignas(struct nlmsghdr) unsigned char bytes[65536];
    struct sockaddr_nl sender;
    socklen_t len = sizeof(sender);
    memset(&sender, 0xff, sizeof(sender));
    ssize_t got = type == RTM_GETLINK
        ? recvfrom(fd, bytes, sizeof(bytes), 0, (struct sockaddr *)&sender, &len)
        : read(fd, bytes, sizeof(bytes));
    CHECK(got == total && !memcmp(bytes, &header, sizeof(header)));
    if (type == RTM_GETLINK)
        CHECK(len == sizeof(sender) && sender.nl_family == AF_NETLINK && sender.nl_pid == 0);
    // The host kernel may split a dump over multiple datagrams.
    for (;;) {
        CHECK(got > 0);
        for (struct nlmsghdr *h = (void *)bytes; NLMSG_OK(h, got); h = NLMSG_NEXT(h, got)) {
            CHECK(h->nlmsg_seq == seq && h->nlmsg_type != NLMSG_ERROR);
            if (h->nlmsg_type == NLMSG_DONE) return online;
            if (h->nlmsg_type == RTM_NEWLINK) {
                CHECK(h->nlmsg_len >= NLMSG_LENGTH(sizeof(struct ifinfomsg)));
                const struct ifinfomsg *link = NLMSG_DATA(h);
                unsigned int required = IFF_UP | IFF_RUNNING | IFF_LOWER_UP;
                if (!(link->ifi_flags & IFF_LOOPBACK) &&
                    (link->ifi_flags & required) == required)
                    online = 1;
            }
        }
        got = recv(fd, bytes, sizeof(bytes), 0);
    }
}

int main(int argc, char **argv) {
    CHECK(argc == 1 || (argc == 2 && !strcmp(argv[1], "--require-carrier")));
    alarm(15);
    int fd = socket(AF_NETLINK, SOCK_RAW, NETLINK_ROUTE);
    CHECK(fd >= 0);
    check_empty(fd);
    int online = dump(fd, RTM_GETLINK, 41);
    if (argc == 2) CHECK(online);
    check_empty(fd);
    dump(fd, RTM_GETADDR, 42);
    check_empty(fd);
    CHECK(close(fd) == 0);
    puts("NETLINK-ROUTE-PASS");
    return 0;
}

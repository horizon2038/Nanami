/* Read-only route queries. The sender can return DONE separately. */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/rtnetlink.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { fprintf(stderr, "line %d: %s\n", __LINE__, #test); return 1; } } while (0)

static int request(int type, unsigned sequence, int method) {
    int fd = socket(AF_NETLINK, SOCK_RAW | SOCK_CLOEXEC, NETLINK_ROUTE);
    CHECK(fd >= 0);
    struct sockaddr_nl address = {.nl_family = AF_NETLINK};
    CHECK(bind(fd, (struct sockaddr *)&address, sizeof(address)) == 0);
    struct {
        struct nlmsghdr header;
        struct rtgenmsg family;
    } query = {
        .header = {
            .nlmsg_len = NLMSG_LENGTH(sizeof(struct rtgenmsg)),
            .nlmsg_type = type,
            .nlmsg_flags = NLM_F_REQUEST | NLM_F_DUMP,
            .nlmsg_seq = sequence,
        },
        .family = {.rtgen_family = AF_INET},
    };
    CHECK(send(fd, &query, sizeof(query), 0) == sizeof(query));
    struct pollfd pollfd = {.fd = fd, .events = POLLIN};
    CHECK(poll(&pollfd, 1, 1000) == 1 && (pollfd.revents & POLLIN));

    struct nlmsghdr first;
    ssize_t full = recv(fd, &first, sizeof(first), MSG_PEEK | MSG_TRUNC | MSG_DONTWAIT);
    CHECK(full > (ssize_t)sizeof(first));
    CHECK(first.nlmsg_seq == sequence);
    CHECK(first.nlmsg_type == (type == RTM_GETLINK ? RTM_NEWLINK : RTM_NEWADDR));
    CHECK(poll(&pollfd, 1, 0) == 1 && (pollfd.revents & POLLIN));

    char data[65536];
    CHECK((size_t)full < sizeof(data));
    if (method == 0) {
        socklen_t len = sizeof(address);
        memset(&address, 0xff, sizeof(address));
        CHECK(recvfrom(fd, data, sizeof(data), 0, (struct sockaddr *)&address, &len) == full);
        CHECK(len == sizeof(address) && address.nl_family == AF_NETLINK && address.nl_pid == 0);
    } else if (method == 1) {
        CHECK(read(fd, data, sizeof(data)) == full);
    } else {
        struct iovec vec[] = {{data, 5}, {data + 5, sizeof(first) - 5}};
        char control[64];
        struct msghdr msg = {
            .msg_iov = vec, .msg_iovlen = 2,
            .msg_control = control, .msg_controllen = sizeof(control),
        };
        CHECK(recvmsg(fd, &msg, 0) == (ssize_t)sizeof(first));
        CHECK((msg.msg_flags & MSG_TRUNC) && msg.msg_controllen == 0);
    }
    CHECK(!memcmp(data, &first, sizeof(first)));
    // A second datagram may contain the remainder of a Linux multipart dump.
    while (poll(&pollfd, 1, 0) == 1) {
        ssize_t size = recv(fd, data, sizeof(data), MSG_DONTWAIT);
        CHECK(size > 0);
        struct nlmsghdr next;
        CHECK(size >= (ssize_t)sizeof(next));
        memcpy(&next, data, sizeof(next));
        CHECK(next.nlmsg_seq == sequence && next.nlmsg_type != NLMSG_ERROR);
    }
    CHECK(recv(fd, data, 1, MSG_DONTWAIT) == -1 && errno == EAGAIN);
    CHECK(close(fd) == 0);
    return 0;
}

int main(void) {
    CHECK(request(RTM_GETLINK, 17, 0) == 0);
    CHECK(request(RTM_GETADDR, 18, 1) == 0);
    CHECK(request(RTM_GETLINK, 19, 2) == 0);
    puts("ROUTE-NETLINK-PASS");
    return 0;
}

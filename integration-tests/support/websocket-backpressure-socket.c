#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dlfcn.h>
#include <stdatomic.h>
#include <stdint.h>
#include <sys/socket.h>

static atomic_uint next_loopback_port;

void garcon_test_limit_next_loopback(uint16_t port)
{
    atomic_store(&next_loopback_port, port);
}

static unsigned loopback_port(const struct sockaddr *address, socklen_t length)
{
    if (!address || length < sizeof(address->sa_family))
        return 0;
    if (address->sa_family == AF_INET && length >= sizeof(struct sockaddr_in)) {
        const struct sockaddr_in *v4 = (const struct sockaddr_in *)address;
        if ((ntohl(v4->sin_addr.s_addr) >> 24) == 127)
            return ntohs(v4->sin_port);
    }
    if (address->sa_family == AF_INET6 && length >= sizeof(struct sockaddr_in6)) {
        const struct sockaddr_in6 *v6 = (const struct sockaddr_in6 *)address;
        if (IN6_IS_ADDR_LOOPBACK(&v6->sin6_addr))
            return ntohs(v6->sin6_port);
    }
    return 0;
}

int connect(int fd, const struct sockaddr *address, socklen_t length)
{
    int (*next)(int, const struct sockaddr *, socklen_t) = dlsym(RTLD_NEXT, "connect");
    unsigned port = loopback_port(address, length);
    if (port && atomic_compare_exchange_strong(&next_loopback_port, &port, 0)) {
        // Only the paused fixture socket gets smaller buffers; normal clients keep the host defaults.
        int limit = 64 * 1024;
        if (setsockopt(fd, SOL_SOCKET, SO_SNDBUF, &limit, sizeof(limit))
            || setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &limit, sizeof(limit)))
            return -1;
    }
    return next(fd, address, length);
}

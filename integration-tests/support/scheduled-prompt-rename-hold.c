#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
#include <poll.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

static int (*rename_file)(const char *, const char *);
static const char *target_path;
static atomic_bool claimed;
static struct sockaddr_un listener = { .sun_family = AF_UNIX };

__attribute__((constructor)) static void load_hold(void) {
    rename_file = dlsym(RTLD_NEXT, "rename");
    const char *target = getenv("GARCON_TEST_SCHEDULE_RENAME_TARGET");
    const char *socket_path = getenv("GARCON_TEST_SCHEDULE_RENAME_SOCKET");
    if (!rename_file || !target || !socket_path || strlen(socket_path) >= sizeof(listener.sun_path))
        return;
    target_path = strdup(target);
    strcpy(listener.sun_path, socket_path);
    // Do not load the fixture into children launched by the controller.
    unsetenv("LD_PRELOAD");
    unsetenv("GARCON_TEST_SCHEDULE_RENAME_TARGET");
    unsetenv("GARCON_TEST_SCHEDULE_RENAME_SOCKET");
}

static long long monotonic_ms(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        return -1;
    return 1000LL * now.tv_sec + now.tv_nsec / 1000000;
}

static int remaining_ms(long long deadline) {
    long long now = monotonic_ms();
    if (now < 0 || now >= deadline) {
        errno = ETIMEDOUT;
        return 0;
    }
    return (int)(deadline - now);
}

static bool wait_ready(int fd, short events, long long deadline) {
    struct pollfd ready = { .fd = fd, .events = events };
    int remaining;
    while ((remaining = remaining_ms(deadline)) > 0) {
        int result = poll(&ready, 1, remaining);
        if (result > 0)
            return true;
        if (result < 0 && errno == EINTR)
            continue;
        if (result == 0)
            errno = ETIMEDOUT;
        break;
    }
    return false;
}

static bool connect_hold(int fd, long long deadline) {
    while (remaining_ms(deadline) > 0) {
        if (connect(fd, (struct sockaddr *)&listener, sizeof(listener)) == 0 || errno == EISCONN)
            return true;
        if (errno == EINTR)
            continue;
        if (errno == EINPROGRESS || errno == EALREADY) {
            int result;
            socklen_t size = sizeof(result);
            if (!wait_ready(fd, POLLOUT, deadline) || getsockopt(fd, SOL_SOCKET, SO_ERROR, &result, &size) < 0)
                return false;
            if (result == 0)
                return true;
            errno = result;
        }
        return false;
    }
    return false;
}

static bool transfer(int fd, char *bytes, size_t size, short events, long long deadline) {
    while (size > 0 && wait_ready(fd, events, deadline)) {
        ssize_t count = events == POLLOUT ? send(fd, bytes, size, MSG_NOSIGNAL) : recv(fd, bytes, size, 0);
        if (count < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK))
            continue;
        if (count <= 0)
            return false;
        bytes += count;
        size -= (size_t)count;
    }
    return size == 0;
}

static void hold_rename(const char *source, const char *target) {
    long long start = monotonic_ms();
    if (start < 0)
        goto failed;
    const long long deadline = start + 25000;
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (fd < 0)
        goto failed;
    if (!connect_hold(fd, deadline)) {
        if (errno != ENOENT)
            goto close_failed;
        atomic_store(&claimed, false);
        close(fd);
        return;
    }
    char request[2 * PATH_MAX + 32];
    int size = snprintf(request, sizeof(request), "%ld\n%s\n%s", (long)getpid(), source, target);
    char release, ack = 'A';
    if (size < 0 || (size_t)size >= sizeof(request)
        || !transfer(fd, request, (size_t)size + 1, POLLOUT, deadline)
        || !transfer(fd, &release, 1, POLLIN, deadline)
        || release != 'R'
        || !transfer(fd, &ack, 1, POLLOUT, deadline))
        goto close_failed;
    close(fd);
    return;

close_failed:
    close(fd);
failed:
    fputs("Scheduled prompt rename hold was not released; proceeding with the original rename.\n", stderr);
}

int rename(const char *source, const char *target) {
    if (!rename_file) {
        errno = ENOSYS;
        return -1;
    }
    if (source && target && target_path && strcmp(target, target_path) == 0 && !atomic_exchange(&claimed, true)) {
        const int saved_errno = errno;
        hold_rename(source, target);
        errno = saved_errno;
    }
    return rename_file(source, target);
}

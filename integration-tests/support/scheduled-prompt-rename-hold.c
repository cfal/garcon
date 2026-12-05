#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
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

static void hold_rename(const char *source, const char *target) {
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    const struct timeval timeout = { .tv_sec = 25 };
    if (fd < 0)
        goto failed;
    if (setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout)) < 0
        || setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout)) < 0)
        goto close_failed;
    if (connect(fd, (struct sockaddr *)&listener, sizeof(listener)) < 0) {
        if (errno != ENOENT)
            goto close_failed;
        atomic_store(&claimed, false);
        close(fd);
        return;
    }
    char request[2 * PATH_MAX + 32];
    int size = snprintf(request, sizeof(request), "%ld\n%s\n%s", (long)getpid(), source, target);
    char release;
    if (size < 0 || (size_t)size >= sizeof(request)
        || send(fd, request, (size_t)size + 1, MSG_NOSIGNAL) != size + 1
        || recv(fd, &release, 1, 0) != 1
        || release != 'R'
        || send(fd, "A", 1, MSG_NOSIGNAL) != 1)
        goto close_failed;
    close(fd);
    return;

close_failed:
    close(fd);
failed:
    fputs("Scheduled prompt rename hold was not released; proceeding with the original rename.\n", stderr);
}

int rename(const char *source, const char *target) {
    if (target_path && strcmp(target, target_path) == 0 && !atomic_exchange(&claimed, true)) {
        const int saved_errno = errno;
        hold_rename(source, target);
        errno = saved_errno;
    }
    return rename_file(source, target);
}

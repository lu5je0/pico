// POSIX file access for libghostty's Kitty graphics loader. The caller checks
// the canonical path against the protocol policy before and after this open.
#define _DARWIN_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <sys/stat.h>
#include <unistd.h>

static bool same_regular_file(const struct stat *path, const struct stat *fd) {
    return S_ISREG(path->st_mode) && S_ISREG(fd->st_mode) &&
           path->st_dev == fd->st_dev && path->st_ino == fd->st_ino;
}

int pico_kitty_open(const char *path, uint64_t *size) {
    struct stat before, opened;
    if (lstat(path, &before) || !S_ISREG(before.st_mode)) return -1;
    // A FIFO substituted between lstat and open must not block the terminal.
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOCTTY | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0) return -1;
    if (fstat(fd, &opened) || !same_regular_file(&before, &opened) || opened.st_size < 0) {
        close(fd);
        return -1;
    }
    *size = (uint64_t)opened.st_size;
    return fd;
}

void pico_kitty_remove(const char *path, int fd) {
    struct stat current, opened;
    if (!lstat(path, &current) && !fstat(fd, &opened) && same_regular_file(&current, &opened))
        unlink(path);
}

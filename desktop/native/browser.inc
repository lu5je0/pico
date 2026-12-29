// Included at the end of vt.c. Only for a locally authenticated BrowserFrame.
// The terminal cannot supply the path, protocol options, or the bytes written
// while the file medium is enabled.
#include <stdio.h>
#include <sys/stat.h>
#include <unistd.h>

static uint64_t browser_generation(PawVt *v) {
    GhosttyKittyGraphics graphics = NULL;
    if (ghostty_terminal_get(v->terminal, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS,
                             &graphics) != GHOSTTY_SUCCESS || !graphics) return 0;
    GhosttyKittyGraphicsImage image = ghostty_kitty_graphics_image(graphics, 1);
    uint64_t generation = 0;
    if (image) ghostty_kitty_graphics_image_get(
        image, GHOSTTY_KITTY_GRAPHICS_IMAGE_DATA_GENERATION, &generation);
    return generation;
}

bool paw_vt_browser_frame(PawVt *v, int fd, uint32_t width, uint32_t height) {
    struct stat st;
    if (!valid_image(width, height) || fd < 0 || fstat(fd, &st) ||
        !S_ISREG(st.st_mode) || (st.st_mode & 07777) != 0600 || st.st_nlink != 1 ||
        st.st_uid != geteuid() || st.st_size != (int64_t)width * height * 4) return false;

    char path[32], apc[160];
#ifdef __APPLE__
    int n = snprintf(path, sizeof(path), "/dev/fd/%d", fd);
#else
    int n = snprintf(path, sizeof(path), "/proc/self/fd/%d", fd);
#endif
    int used = snprintf(apc, sizeof(apc),
        "\033_Ga=T,f=32,s=%u,v=%u,S=%u,t=f,i=1,p=1,C=1,q=2;",
        width, height, width * height * 4);
    if (n <= 0 || n >= (int)sizeof(path) || used <= 0 ||
        used + 4 * ((n+2)/3) > (int)sizeof(apc)) return false;
    static const char digits[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for (int i = 0; i < n; i += 3) {
        uint32_t bits = (uint32_t)path[i] << 16;
        if (i+1 < n) bits |= (uint32_t)path[i+1] << 8;
        if (i+2 < n) bits |= (uint32_t)path[i+2];
        apc[used++] = digits[bits >> 18];
        apc[used++] = digits[(bits >> 12) & 63];
        apc[used++] = i+1 < n ? digits[(bits >> 6) & 63] : '=';
        apc[used++] = i+2 < n ? digits[bits & 63] : '=';
    }

    // Finish or cancel any preceding untrusted control string while file
    // access is still disabled. Enter a fresh APC with an entirely fixed
    // header and a pinned fd. Only ST may execute with file access enabled.
    GhosttyTerminal t = v->terminal;
    const uint8_t cancel = 0x18;
    const uint8_t end[] = {0x1b, '\\'};
    const bool yes = true, no = false;
    const size_t replies = v->reply_len;
    ghostty_terminal_vt_write(t, &cancel, 1);
    ghostty_terminal_vt_write(t, (const uint8_t *)apc, (size_t)used);
    uint64_t previous = browser_generation(v);
    if (ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_FILE, &yes)
        != GHOSTTY_SUCCESS) {
        ghostty_terminal_vt_write(t, &cancel, 1);
        v->reply_len = replies;
        return false;
    }
    ghostty_terminal_vt_write(t, end, sizeof(end));
    // This option is an infallible bool assignment once enabled. Never
    // return a file-enabled terminal to a caller, even on an ABI mismatch.
    if (ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_MEDIUM_FILE, &no)
        != GHOSTTY_SUCCESS) abort();
    v->reply_len = replies;
    uint64_t generation = browser_generation(v);
    return generation && previous != generation;
}

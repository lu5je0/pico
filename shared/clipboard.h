// libghostty owns OSC parsing, base64 and response framing. The platform
// lends its clipboard only for the current synchronous VT write.
#pragma once
#include <ghostty/vt.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

enum { PICO_CLIP_LIMIT = 512 * 1024 };
typedef struct {
    void *context;
    bool (*read)(void *, const uint8_t **, size_t *);
    bool (*write)(void *, const uint8_t *, size_t);
} PicoClipboard;

static const PicoClipboard *pico_clipboard(void *userdata);

static bool pico_plain_text(GhosttyString mime) {
    return mime.len == 10 && !memcmp(mime.ptr, "text/plain", 10);
}

static void pico_write_clip(GhosttyTerminal terminal, void *ctx, const GhosttyClipboardWrite *req) {
    (void)terminal;
    const PicoClipboard *clip = pico_clipboard(ctx);
    GhosttyClipboardWriteReply reply = {
        .size = sizeof(reply), .result = GHOSTTY_CLIPBOARD_WRITE_RESULT_DENIED
    };
    if (clip && req->location == GHOSTTY_CLIPBOARD_LOCATION_STANDARD) {
        reply.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_UNSUPPORTED;
        // A zero-item write clears the clipboard. Never open URIs or other data.
        if (!req->contents_len || (req->contents_len == 1 && pico_plain_text(req->contents[0].mime))) {
            GhosttyString data = req->contents_len ? req->contents[0].data : (GhosttyString){0};
            if (data.len <= PICO_CLIP_LIMIT && clip->write(clip->context, data.ptr, data.len))
                reply.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS;
        }
    }
    req->reply(req, &reply);
}

static void pico_read_clip(GhosttyTerminal terminal, void *ctx, const GhosttyClipboardRead *req) {
    (void)terminal;
    const PicoClipboard *clip = pico_clipboard(ctx);
    GhosttyClipboardReadReply reply = {
        .size = sizeof(reply), .result = GHOSTTY_CLIPBOARD_READ_RESULT_DENIED
    };
    GhosttyClipboardContent text = {.mime = {(const uint8_t *)"text/plain", 10}};
    if (clip && req->location == GHOSTTY_CLIPBOARD_LOCATION_STANDARD && !req->list &&
        req->mimes_len == 1 && pico_plain_text(req->mimes[0]) &&
        clip->read(clip->context, &text.data.ptr, &text.data.len) && text.data.len <= PICO_CLIP_LIMIT) {
        reply.result = GHOSTTY_CLIPBOARD_READ_RESULT_SUCCESS;
        reply.contents = &text;
        reply.contents_len = 1;
    }
    req->reply(req, &reply);
}

static bool pico_install_clipboard(GhosttyTerminal t) {
    return ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE, (const void *)pico_write_clip) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_CLIPBOARD_READ, (const void *)pico_read_clip) == GHOSTTY_SUCCESS;
}

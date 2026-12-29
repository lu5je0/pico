// libghostty handles OSC 52/5522 parsing, base64, aliases, IDs and reply framing.
// Clipboard pointers are borrowed only until the synchronous reply returns.
#pragma once
#include <ghostty/vt.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

enum { PICO_CLIP_LIMIT = 512 * 1024, PICO_MIME_LIMIT = 64 * 1024 * 1024 };
typedef struct {
    void *context;
    // Text-only system adapters (Android).
    bool (*read)(void *, const uint8_t **, size_t *);
    bool (*write)(void *, const uint8_t *, size_t);
    // Native MIME adapters. One representation per system clipboard item.
    bool (*get)(void *, bool primary, GhosttyClipboardContent *);
    bool (*put)(void *, bool primary, const GhosttyClipboardContent *, size_t);
    bool primary;
} PicoClipboard;

static const PicoClipboard *pico_clipboard(void *userdata);

static bool pico_plain_text(GhosttyString mime) {
    return mime.len == 10 && !memcmp(mime.ptr, "text/plain", 10);
}

static bool pico_location(const PicoClipboard *clip, GhosttyClipboardLocation location) {
    return location == GHOSTTY_CLIPBOARD_LOCATION_STANDARD ||
           (clip->primary && location == GHOSTTY_CLIPBOARD_LOCATION_PRIMARY);
}

static void pico_write_clip(GhosttyTerminal terminal, void *ctx, const GhosttyClipboardWrite *req) {
    (void)terminal;
    const PicoClipboard *clip = pico_clipboard(ctx);
    GhosttyClipboardWriteReply reply = {
        .size = sizeof(reply), .result = GHOSTTY_CLIPBOARD_WRITE_RESULT_DENIED
    };
    if (clip && !pico_location(clip, req->location)) {
        reply.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_UNSUPPORTED;
    } else if (clip && clip->put) {
        bool primary = req->location == GHOSTTY_CLIPBOARD_LOCATION_PRIMARY;
        if (clip->put(clip->context, primary, req->contents, req->contents_len))
            reply.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS;
        else
            reply.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_INVALID_DATA;
    } else if (clip && clip->write) {
        reply.result = GHOSTTY_CLIPBOARD_WRITE_RESULT_UNSUPPORTED;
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
    GhosttyClipboardContent item = {.mime = {(const uint8_t *)"text/plain", 10}};
    if (clip && !pico_location(clip, req->location)) {
        reply.result = GHOSTTY_CLIPBOARD_READ_RESULT_UNSUPPORTED;
    } else if (clip) {
        bool primary = req->location == GHOSTTY_CLIPBOARD_LOCATION_PRIMARY;
        bool ok = clip->get ? clip->get(clip->context, primary, &item)
                            : clip->read && clip->read(clip->context, &item.data.ptr, &item.data.len);
        if (ok && item.data.len <= (clip->get ? PICO_MIME_LIMIT : PICO_CLIP_LIMIT)) {
            reply.result = GHOSTTY_CLIPBOARD_READ_RESULT_SUCCESS;
            if (item.mime.len) {
                reply.available = &item.mime;
                reply.available_len = 1;
                // libghostty filters unrequested MIME types.
                reply.contents = &item;
                reply.contents_len = 1;
            }
        } else if (ok) reply.result = GHOSTTY_CLIPBOARD_READ_RESULT_IO_ERROR;
    }
    req->reply(req, &reply);
}

static bool pico_install_clipboard(GhosttyTerminal t) {
    return ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE, (const void *)pico_write_clip) == GHOSTTY_SUCCESS &&
           ghostty_terminal_set(t, GHOSTTY_TERMINAL_OPT_CLIPBOARD_READ, (const void *)pico_read_clip) == GHOSTTY_SUCCESS;
}

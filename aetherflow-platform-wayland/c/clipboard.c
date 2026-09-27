/**
 * @file clipboard.c
 * @brief Clipboard read/write/watch via a wlr/ext data-control manager.
 *
 * Standard Wayland data-device clipboard flow, but using a data-control
 * protocol (works without needing keyboard/pointer focus, which the normal
 * wl_data_device requires and a headless input-sync tool like AetherFlow
 * does not have).
 *
 * Two compositor-side protocols implement this, wire-for-wire identical
 * (ext-data-control-v1 is a straight standardization of wlr's original,
 * same requests/events, only the interface names changed):
 *   - zwlr_data_control_manager_v1 (wlroots compositors: Hyprland, Sway...)
 *   - ext_data_control_manager_v1  (newer compositors: KWin 6.1+ advertises
 *     only this one, not the wlr original)
 * `struct dc_ops` below is a small vtable so the rest of this file is
 * written once against whichever manager the compositor actually bound
 * (see aether_wayland_connect() / AetherWaylandCtx in connection.c).
 *
 * Read:
 *   1. Compositor sends data_offer (new offer object) then selection
 *      (that offer becomes the current clipboard owner).
 *   2. Offer sends one offer(mime_type) event per available MIME type.
 *   3. To fetch data: create a pipe, call offer.receive(mime, write_fd),
 *      close write_fd on our side, then read from read_fd until EOF.
 *
 * Write:
 *   1. Create a data source, advertise one MIME type via offer(mime).
 *   2. Call device.set_selection(source).
 *   3. When another client (or ourselves reading back) requests the
 *      data, the compositor fires source's send(mime, fd) event; we
 *      write our stored buffer to fd and close it.
 */

#define _DEFAULT_SOURCE
#include "aether_wayland.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <pthread.h>
#include <unistd.h>
#include <errno.h>
#include <poll.h>

#include "protocol-dc-client.h"
#include "protocol-edc-client.h"

#define AETHER_CLIPBOARD_MAX_MIME 16

struct aether_clipboard {
    AetherWaylandCtx *ctx;
    const struct dc_ops *ops;
    void *device; /* struct {zwlr,ext}_data_control_device_v1 * */

    /* Most recent offer advertised as the current selection. */
    void *current_offer; /* struct {zwlr,ext}_data_control_offer_v1 * */
    char *current_mimes[AETHER_CLIPBOARD_MAX_MIME];
    int current_mime_count;

    /* Outgoing write: our own source + the data we're serving. */
    void *write_source; /* struct {zwlr,ext}_data_control_source_v1 * */
    char *write_mime;
    uint8_t *write_data;
    uint32_t write_size;

    aether_clipboard_callback callback;
    void *callback_user_data;
    /* selection arrived; announce after this dispatch burst so every
     * offer(mime) in the same read is visible. Announcing inside the
     * selection callback sends the path string before text/uri-list exists. */
    int announce_pending;
};

/* Common text-mime aliases, several real apps disagree on which one to ask
 * for when pasting the same plain-text content. Declared early (needed by
 * common_source_handle_send below, well before the read-side preference
 * list this doubles as further down). */
static const char *TEXT_MIME_PREFERENCE[] = {
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
    NULL,
};

static bool
is_text_mime(const char *mime)
{
    if (!mime) return false;
    for (int p = 0; TEXT_MIME_PREFERENCE[p] != NULL; p++) {
        if (strcmp(mime, TEXT_MIME_PREFERENCE[p]) == 0) return true;
    }
    return false;
}

/* ——————————————————————————————————————————————————————— */
/* Backend vtable: the only place that names zwlr_ or ext_ types directly.       */

struct dc_ops {
    void *(*get_data_device)(void *mgr, struct wl_seat *seat);
    void *(*create_data_source)(void *mgr);
    void (*device_add_listener)(void *device, void *cb);
    void (*offer_add_listener)(void *offer, void *cb);
    void (*source_add_listener)(void *source, void *cb);
    void (*offer_destroy)(void *offer);
    void (*offer_receive)(void *offer, const char *mime, int fd);
    void (*device_destroy)(void *device);
    void (*device_set_selection)(void *device, void *source);
    void (*source_destroy)(void *source);
    void (*source_offer)(void *source, const char *mime);
};

/* ——————————————————————————————————————————————————————— */
/* Shared logic (backend-agnostic) — the listener shims below all funnel here.   */

static void
common_offer_handle_offer(struct aether_clipboard *cb, const char *mime_type)
{
    if (!cb || cb->current_mime_count >= AETHER_CLIPBOARD_MAX_MIME) return;
    cb->current_mimes[cb->current_mime_count++] = strdup(mime_type);
}

static void
common_device_handle_data_offer(struct aether_clipboard *cb, void *offer)
{
    if (!cb) return;
    /* A new offer object means a new copy/selection cycle is starting.
     * Reset the collected-mimes array *now*, before the offer listener
     * starts appending this offer's mime types to it -- otherwise mime
     * strings from every selection since process start pile up in the
     * same array, and current_mimes[0] (the "primary" mime picked in
     * device_handle_selection below) sticks forever to whichever mime
     * happened to be collected first, ignoring all later real copies. */
    for (int i = 0; i < cb->current_mime_count; i++) {
        free(cb->current_mimes[i]);
        cb->current_mimes[i] = NULL;
    }
    cb->current_mime_count = 0;

    cb->ops->offer_add_listener(offer, cb);
}

static void
common_device_handle_selection(struct aether_clipboard *cb, void *offer)
{
    if (!cb) return;
    /* Destroy the previous offer (if any) now that a new one supersedes it. */
    if (cb->current_offer && cb->current_offer != offer) {
        cb->ops->offer_destroy(cb->current_offer);
    }
    cb->current_offer = offer; /* may be NULL if selection was cleared */
    cb->announce_pending = 1;
}

static void
common_device_handle_finished(struct aether_clipboard *cb)
{
    if (!cb) return;
    /* Compositor is done with this device object (e.g. seat removed). */
    cb->device = NULL;
}

struct clip_send {
    int fd;
    uint8_t *data;
    uint32_t size;
};

/* Write on a detached thread. A screenshot does not fit in a pipe buffer.
 * write() here used to block the Wayland dispatch thread, which deadlocks
 * a same-process read and wedges whatever app is pasting (that is the
 * Hermes + aetherflow abort). */
static void *
clip_send_thread(void *arg)
{
    struct clip_send *s = arg;
    uint32_t written = 0;
    while (written < s->size) {
        ssize_t n = write(s->fd, s->data + written, s->size - written);
        if (n < 0) {
            if (errno == EINTR) continue;
            break; /* EPIPE: the paste target went away */
        }
        if (n == 0) break;
        written += (uint32_t)n;
    }
    close(s->fd);
    free(s->data);
    free(s);
    return NULL;
}

static void
common_source_handle_send(struct aether_clipboard *cb, const char *mime_type, int32_t fd)
{
    if (!cb || !cb->write_data || cb->write_size == 0) { close(fd); return; }

    /* We advertise every TEXT_MIME_PREFERENCE alias for text content (see
     * aether_clipboard_write), so a request for any of them -- not just
     * the exact mime string the source data arrived as -- should be
     * served the same bytes. Requiring exact equality here rejects a
     * request for "text/plain" when we stored write_mime as
     * "text/plain;charset=utf-8" (semantically the same content),
     * silently failing a plain Ctrl+V in apps that ask for a different
     * alias than the one we happened to remember, even though the data
     * is right there. Non-text content (images, file lists) still needs
     * an exact match since those aliases aren't interchangeable. */
    bool mime_ok = cb->write_mime && mime_type
        && (strcmp(mime_type, cb->write_mime) == 0
            || (is_text_mime(cb->write_mime) && is_text_mime(mime_type)));
    if (!mime_ok) {
        close(fd);
        return;
    }

    struct clip_send *s = malloc(sizeof(*s));
    if (!s) { close(fd); return; }
    s->data = malloc(cb->write_size);
    if (!s->data) { free(s); close(fd); return; }
    memcpy(s->data, cb->write_data, cb->write_size);
    s->size = cb->write_size;
    s->fd = fd;

    pthread_t thread;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
    if (pthread_create(&thread, &attr, clip_send_thread, s) != 0) {
        free(s->data);
        free(s);
        close(fd);
    }
    pthread_attr_destroy(&attr);
}

static void
common_source_handle_cancelled(struct aether_clipboard *cb, void *source)
{
    if (!cb) return;
    /* Another client took ownership of the selection; free our copy. */
    if (cb->write_source == source) {
        cb->ops->source_destroy(source);
        cb->write_source = NULL;
        free(cb->write_mime);
        cb->write_mime = NULL;
        free(cb->write_data);
        cb->write_data = NULL;
        cb->write_size = 0;
    }
}

/* ——————————————————————————————————————————————————————— */
/* zwlr backend: thin typed shims over the shared logic above.                   */

static void
zwlr_offer_handle_offer(void *data, struct zwlr_data_control_offer_v1 *offer,
    const char *mime_type)
{
    (void)offer;
    common_offer_handle_offer(data, mime_type);
}

static const struct zwlr_data_control_offer_v1_listener zwlr_offer_listener = {
    .offer = zwlr_offer_handle_offer,
};

static void
zwlr_device_handle_data_offer(void *data, struct zwlr_data_control_device_v1 *device,
    struct zwlr_data_control_offer_v1 *offer)
{
    (void)device;
    common_device_handle_data_offer(data, offer);
}

static void
zwlr_device_handle_selection(void *data, struct zwlr_data_control_device_v1 *device,
    struct zwlr_data_control_offer_v1 *offer)
{
    (void)device;
    common_device_handle_selection(data, offer);
}

static void
zwlr_device_handle_finished(void *data, struct zwlr_data_control_device_v1 *device)
{
    (void)device;
    common_device_handle_finished(data);
}

static void
zwlr_device_handle_primary_selection(void *data,
    struct zwlr_data_control_device_v1 *device,
    struct zwlr_data_control_offer_v1 *offer)
{
    (void)data; (void)device; (void)offer;
    /* Primary selection (X11-style middle-click paste) not handled. */
}

static const struct zwlr_data_control_device_v1_listener zwlr_device_listener = {
    .data_offer = zwlr_device_handle_data_offer,
    .selection = zwlr_device_handle_selection,
    .finished = zwlr_device_handle_finished,
    .primary_selection = zwlr_device_handle_primary_selection,
};

static void
zwlr_source_handle_send(void *data, struct zwlr_data_control_source_v1 *source,
    const char *mime_type, int32_t fd)
{
    (void)source;
    common_source_handle_send(data, mime_type, fd);
}

static void
zwlr_source_handle_cancelled(void *data, struct zwlr_data_control_source_v1 *source)
{
    common_source_handle_cancelled(data, source);
}

static const struct zwlr_data_control_source_v1_listener zwlr_source_listener = {
    .send = zwlr_source_handle_send,
    .cancelled = zwlr_source_handle_cancelled,
};

static void *zwlr_get_data_device(void *mgr, struct wl_seat *seat)
{
    return zwlr_data_control_manager_v1_get_data_device(mgr, seat);
}
static void *zwlr_create_data_source(void *mgr)
{
    return zwlr_data_control_manager_v1_create_data_source(mgr);
}
static void zwlr_device_add_listener(void *device, void *cb)
{
    zwlr_data_control_device_v1_add_listener(device, &zwlr_device_listener, cb);
}
static void zwlr_offer_add_listener(void *offer, void *cb)
{
    zwlr_data_control_offer_v1_add_listener(offer, &zwlr_offer_listener, cb);
}
static void zwlr_source_add_listener(void *source, void *cb)
{
    zwlr_data_control_source_v1_add_listener(source, &zwlr_source_listener, cb);
}
static void zwlr_offer_destroy(void *offer)
{
    zwlr_data_control_offer_v1_destroy(offer);
}
static void zwlr_offer_receive(void *offer, const char *mime, int fd)
{
    zwlr_data_control_offer_v1_receive(offer, mime, fd);
}
static void zwlr_device_destroy(void *device)
{
    zwlr_data_control_device_v1_destroy(device);
}
static void zwlr_device_set_selection(void *device, void *source)
{
    zwlr_data_control_device_v1_set_selection(device, source);
}
static void zwlr_source_destroy(void *source)
{
    zwlr_data_control_source_v1_destroy(source);
}
static void zwlr_source_offer(void *source, const char *mime)
{
    zwlr_data_control_source_v1_offer(source, mime);
}

static const struct dc_ops zwlr_ops = {
    .get_data_device = zwlr_get_data_device,
    .create_data_source = zwlr_create_data_source,
    .device_add_listener = zwlr_device_add_listener,
    .offer_add_listener = zwlr_offer_add_listener,
    .source_add_listener = zwlr_source_add_listener,
    .offer_destroy = zwlr_offer_destroy,
    .offer_receive = zwlr_offer_receive,
    .device_destroy = zwlr_device_destroy,
    .device_set_selection = zwlr_device_set_selection,
    .source_destroy = zwlr_source_destroy,
    .source_offer = zwlr_source_offer,
};

/* ——————————————————————————————————————————————————————— */
/* ext backend: same shims, over ext_data_control_v1 (standardized wlr fork).     */

static void
ext_offer_handle_offer(void *data, struct ext_data_control_offer_v1 *offer,
    const char *mime_type)
{
    (void)offer;
    common_offer_handle_offer(data, mime_type);
}

static const struct ext_data_control_offer_v1_listener ext_offer_listener = {
    .offer = ext_offer_handle_offer,
};

static void
ext_device_handle_data_offer(void *data, struct ext_data_control_device_v1 *device,
    struct ext_data_control_offer_v1 *offer)
{
    (void)device;
    common_device_handle_data_offer(data, offer);
}

static void
ext_device_handle_selection(void *data, struct ext_data_control_device_v1 *device,
    struct ext_data_control_offer_v1 *offer)
{
    (void)device;
    common_device_handle_selection(data, offer);
}

static void
ext_device_handle_finished(void *data, struct ext_data_control_device_v1 *device)
{
    (void)device;
    common_device_handle_finished(data);
}

static void
ext_device_handle_primary_selection(void *data,
    struct ext_data_control_device_v1 *device,
    struct ext_data_control_offer_v1 *offer)
{
    (void)data; (void)device; (void)offer;
    /* Primary selection (X11-style middle-click paste) not handled. */
}

static const struct ext_data_control_device_v1_listener ext_device_listener = {
    .data_offer = ext_device_handle_data_offer,
    .selection = ext_device_handle_selection,
    .finished = ext_device_handle_finished,
    .primary_selection = ext_device_handle_primary_selection,
};

static void
ext_source_handle_send(void *data, struct ext_data_control_source_v1 *source,
    const char *mime_type, int32_t fd)
{
    (void)source;
    common_source_handle_send(data, mime_type, fd);
}

static void
ext_source_handle_cancelled(void *data, struct ext_data_control_source_v1 *source)
{
    common_source_handle_cancelled(data, source);
}

static const struct ext_data_control_source_v1_listener ext_source_listener = {
    .send = ext_source_handle_send,
    .cancelled = ext_source_handle_cancelled,
};

static void *ext_get_data_device(void *mgr, struct wl_seat *seat)
{
    return ext_data_control_manager_v1_get_data_device(mgr, seat);
}
static void *ext_create_data_source(void *mgr)
{
    return ext_data_control_manager_v1_create_data_source(mgr);
}
static void ext_device_add_listener(void *device, void *cb)
{
    ext_data_control_device_v1_add_listener(device, &ext_device_listener, cb);
}
static void ext_offer_add_listener(void *offer, void *cb)
{
    ext_data_control_offer_v1_add_listener(offer, &ext_offer_listener, cb);
}
static void ext_source_add_listener(void *source, void *cb)
{
    ext_data_control_source_v1_add_listener(source, &ext_source_listener, cb);
}
static void ext_offer_destroy(void *offer)
{
    ext_data_control_offer_v1_destroy(offer);
}
static void ext_offer_receive(void *offer, const char *mime, int fd)
{
    ext_data_control_offer_v1_receive(offer, mime, fd);
}
static void ext_device_destroy(void *device)
{
    ext_data_control_device_v1_destroy(device);
}
static void ext_device_set_selection(void *device, void *source)
{
    ext_data_control_device_v1_set_selection(device, source);
}
static void ext_source_destroy(void *source)
{
    ext_data_control_source_v1_destroy(source);
}
static void ext_source_offer(void *source, const char *mime)
{
    ext_data_control_source_v1_offer(source, mime);
}

static const struct dc_ops ext_ops = {
    .get_data_device = ext_get_data_device,
    .create_data_source = ext_create_data_source,
    .device_add_listener = ext_device_add_listener,
    .offer_add_listener = ext_offer_add_listener,
    .source_add_listener = ext_source_add_listener,
    .offer_destroy = ext_offer_destroy,
    .offer_receive = ext_offer_receive,
    .device_destroy = ext_device_destroy,
    .device_set_selection = ext_device_set_selection,
    .source_destroy = ext_source_destroy,
    .source_offer = ext_source_offer,
};

/* Prefer a plain-text mime type over anything else (images, HTML, custom
 * app formats, etc.) when a selection offers several -- this is what
 * every real desktop clipboard tool does, and it's what a cross-machine
 * text-copy use case actually wants. Falls back to whatever was offered
 * first if there's no recognizable text mime, so non-text-only selections
 * (e.g. images) still work through aether_clipboard_read() by exact mime.
 * (TEXT_MIME_PREFERENCE itself and is_text_mime() are declared earlier,
 * right after the struct definition -- common_source_handle_send needs
 * them well before this point in the file.) */
static const char *FILE_LIST_MIME_PREFERENCE[] = {
    "text/uri-list",
    "x-special/gnome-copied-files",
    NULL,
};

/* An image copy is the thing a text-only picker drops. Prefer a picture
 * when one is offered; text-only copies do not advertise an image mime. */
static const char *IMAGE_MIME_PREFERENCE[] = {
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/bmp",
    "image/tiff",
    NULL,
};

static const char *
find_mime(struct aether_clipboard *cb, const char **prefs)
{
    for (int p = 0; prefs[p] != NULL; p++) {
        for (int i = 0; i < cb->current_mime_count; i++) {
            if (strcmp(cb->current_mimes[i], prefs[p]) == 0) {
                return cb->current_mimes[i];
            }
        }
    }
    return NULL;
}

static const char *
pick_preferred_mime(struct aether_clipboard *cb)
{
    if (cb->current_mime_count == 0) return NULL;
    const char *image = find_mime(cb, IMAGE_MIME_PREFERENCE);
    if (image) return image;
    /* A file-manager copy is a URI list, not the file. Prefer that over
     * the path string so the session can read the file and send the bytes.
     * Sending text/plain here is how a copied file became a path on the Mac. */
    const char *file = find_mime(cb, FILE_LIST_MIME_PREFERENCE);
    if (file) return file;
    const char *text = find_mime(cb, TEXT_MIME_PREFERENCE);
    if (text) return text;
    return cb->current_mimes[0];
}

static void
clear_current_offer(struct aether_clipboard *cb)
{
    for (int i = 0; i < cb->current_mime_count; i++) {
        free(cb->current_mimes[i]);
        cb->current_mimes[i] = NULL;
    }
    cb->current_mime_count = 0;
    if (cb->current_offer) {
        cb->ops->offer_destroy(cb->current_offer);
        cb->current_offer = NULL;
    }
}

/* ——————————————————————————————————————————————————————— */
/* Public API                                                                     */

struct aether_clipboard *
aether_clipboard_create(AetherWaylandCtx *ctx)
{
    if (!ctx || !ctx->seat) return NULL;

    /* Prefer the standardized ext protocol when both are somehow bound;
     * otherwise use whichever the compositor actually advertised. */
    const struct dc_ops *ops;
    void *mgr;
    if (ctx->ext_data_control_mgr) {
        ops = &ext_ops;
        mgr = ctx->ext_data_control_mgr;
    } else if (ctx->data_control_mgr) {
        ops = &zwlr_ops;
        mgr = ctx->data_control_mgr;
    } else {
        return NULL;
    }

    struct aether_clipboard *cb = calloc(1, sizeof(*cb));
    if (!cb) return NULL;

    cb->ctx = ctx;
    cb->ops = ops;
    cb->device = ops->get_data_device(mgr, ctx->seat);
    if (!cb->device) {
        free(cb);
        return NULL;
    }

    ops->device_add_listener(cb->device, cb);
    wl_display_roundtrip(ctx->display);

    return cb;
}

void
aether_clipboard_destroy(struct aether_clipboard *cb)
{
    if (!cb) return;

    clear_current_offer(cb);

    if (cb->write_source) cb->ops->source_destroy(cb->write_source);
    free(cb->write_mime);
    free(cb->write_data);

    if (cb->device) cb->ops->device_destroy(cb->device);

    free(cb);
}

uint8_t *
aether_clipboard_read(struct aether_clipboard *cb, const char *mime, uint32_t *out_size)
{
    if (out_size) *out_size = 0;
    if (!cb || !cb->current_offer || !mime) return NULL;

    bool mime_available = false;
    for (int i = 0; i < cb->current_mime_count; i++) {
        if (strcmp(cb->current_mimes[i], mime) == 0) { mime_available = true; break; }
    }
    if (!mime_available) return NULL;

    int fds[2];
    if (pipe(fds) != 0) return NULL;

    cb->ops->offer_receive(cb->current_offer, mime, fds[1]);
    close(fds[1]);
    wl_display_flush(cb->ctx->display);

    /* Read until EOF, with a bounded poll loop so a misbehaving source
     * can't hang us forever.
     *
     * IMPORTANT: when this client is *also* the clipboard's own source
     * (self read-after-write), the data only appears in the pipe once
     * the compositor delivers a `send` event back to our own data
     * source and our listener writes into the fd. That event only
     * arrives via the Wayland display fd, so we must service the
     * display's fd in this same loop -- not just the pipe -- or a
     * same-process read-after-write deadlocks until timeout. */
    size_t cap = 4096, len = 0;
    uint8_t *buf = malloc(cap);
    if (!buf) { close(fds[0]); return NULL; }

    int wl_fd = wl_display_get_fd(cb->ctx->display);
    struct pollfd pfds[2] = {
        { .fd = fds[0], .events = POLLIN },
        { .fd = wl_fd,  .events = POLLIN },
    };

    for (;;) {
        while (wl_display_prepare_read(cb->ctx->display) != 0) {
            wl_display_dispatch_pending(cb->ctx->display);
        }
        wl_display_flush(cb->ctx->display);

        int pret = poll(pfds, 2, 2000);
        if (pret <= 0) {
            wl_display_cancel_read(cb->ctx->display);
            break; /* timeout or error */
        }

        if (pfds[1].revents & POLLIN) {
            wl_display_read_events(cb->ctx->display);
            wl_display_dispatch_pending(cb->ctx->display);
        } else {
            wl_display_cancel_read(cb->ctx->display);
        }

        if (pfds[0].revents & (POLLIN | POLLHUP | POLLERR)) {
            if (len == cap) {
                cap *= 2;
                uint8_t *nbuf = realloc(buf, cap);
                if (!nbuf) break;
                buf = nbuf;
            }
            ssize_t n = read(fds[0], buf + len, cap - len);
            if (n <= 0) break; /* EOF or error */
            len += (size_t)n;
        }
    }
    close(fds[0]);

    if (out_size) *out_size = (uint32_t)len;
    return buf;
}

bool
aether_clipboard_write(struct aether_clipboard *cb, const char *mime,
    const uint8_t *data, uint32_t size)
{
    if (!cb || !cb->device || !mime || !data) return false;
    /* A full-screen PNG is a few megabytes. Anything past this is not a
     * paste we should pin in memory or hand to another app in one write. */
    if (size > 32u * 1024u * 1024u) {
        fprintf(stderr, "aether_wayland: refusing clipboard write of %u bytes\n", size);
        return false;
    }

    /* Drop any previous outgoing source before creating a new one. */
    if (cb->write_source) {
        cb->ops->source_destroy(cb->write_source);
        cb->write_source = NULL;
    }
    free(cb->write_mime);
    free(cb->write_data);

    cb->write_mime = strdup(mime);
    cb->write_data = malloc(size);
    if (!cb->write_mime || (!cb->write_data && size > 0)) {
        free(cb->write_mime);
        free(cb->write_data);
        cb->write_mime = NULL;
        cb->write_data = NULL;
        return false;
    }
    memcpy(cb->write_data, data, size);
    cb->write_size = size;

    void *mgr = cb->ops == &ext_ops ? (void *)cb->ctx->ext_data_control_mgr
                                     : (void *)cb->ctx->data_control_mgr;
    cb->write_source = cb->ops->create_data_source(mgr);
    if (!cb->write_source) return false;

    cb->ops->source_add_listener(cb->write_source, cb);
    if (is_text_mime(mime)) {
        /* Advertise every common text-mime alias, not just the one this
         * data happened to arrive as -- see common_source_handle_send's
         * comment for why a single exact mime silently breaks paste in
         * apps that ask for a different (equally valid) text alias. */
        for (int p = 0; TEXT_MIME_PREFERENCE[p] != NULL; p++) {
            cb->ops->source_offer(cb->write_source, TEXT_MIME_PREFERENCE[p]);
        }
    } else {
        cb->ops->source_offer(cb->write_source, mime);
    }
    cb->ops->device_set_selection(cb->device, cb->write_source);
    wl_display_roundtrip(cb->ctx->display);

    return true;
}

void
aether_clipboard_flush(struct aether_clipboard *cb)
{
    if (!cb || !cb->announce_pending || !cb->callback) return;
    cb->announce_pending = 0;
    const char *mime = pick_preferred_mime(cb);
    fprintf(stderr, "aether_wayland: clipboard mime=%s (%d types)\n",
        mime ? mime : "(none)", cb->current_mime_count);
    cb->callback(mime, cb->callback_user_data);
}

void
aether_clipboard_watch(struct aether_clipboard *cb,
    aether_clipboard_callback callback, void *user_data)
{
    if (!cb) return;
    cb->callback = callback;
    cb->callback_user_data = user_data;
}

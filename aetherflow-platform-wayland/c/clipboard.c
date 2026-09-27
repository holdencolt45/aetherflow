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

/* This file is compiled *twice* by build.rs: once as-is (the classic wlr
 * data-control protocol), and once with AETHER_DC_EXT defined (the
 * standardized ext-data-control-v1 successor). The two protocols are
 * wire-identical modulo the name, so every protocol-specific type or
 * function is behind a DC_ (type) or dc_ (function) macro here rather
 * than duplicating this file's ~500 lines of read/write/mime-picking
 * logic. Each compile emits its own variant-suffixed public functions
 * (_zwlr / _ext); clipboard_dispatch.c picks between them at runtime
 * based on which manager the compositor actually advertised (KWin only
 * ever advertises ext_; wlroots compositors only ever advertise zwlr_),
 * and is the only place that exposes the plain aether_clipboard_ names
 * the rest of the codebase calls. */
#ifdef AETHER_DC_EXT
#include "protocol-edc-client.h"
#define DC_MANAGER_T struct ext_data_control_manager_v1
#define DC_DEVICE_T struct ext_data_control_device_v1
#define DC_OFFER_T struct ext_data_control_offer_v1
#define DC_SOURCE_T struct ext_data_control_source_v1
#define DC_DEVICE_LISTENER_T ext_data_control_device_v1_listener
#define DC_OFFER_LISTENER_T ext_data_control_offer_v1_listener
#define DC_SOURCE_LISTENER_T ext_data_control_source_v1_listener
#define dc_manager_get_data_device ext_data_control_manager_v1_get_data_device
#define dc_manager_create_data_source ext_data_control_manager_v1_create_data_source
#define dc_device_add_listener ext_data_control_device_v1_add_listener
#define dc_device_set_selection ext_data_control_device_v1_set_selection
#define dc_device_destroy ext_data_control_device_v1_destroy
#define dc_offer_add_listener ext_data_control_offer_v1_add_listener
#define dc_offer_receive ext_data_control_offer_v1_receive
#define dc_offer_destroy ext_data_control_offer_v1_destroy
#define dc_source_add_listener ext_data_control_source_v1_add_listener
#define dc_source_offer ext_data_control_source_v1_offer
#define dc_source_destroy ext_data_control_source_v1_destroy
#define AETHER_CLIPBOARD_CREATE aether_clipboard_create_ext
#define AETHER_CLIPBOARD_DESTROY aether_clipboard_destroy_ext
#define AETHER_CLIPBOARD_READ aether_clipboard_read_ext
#define AETHER_CLIPBOARD_WRITE aether_clipboard_write_ext
#define AETHER_CLIPBOARD_FLUSH aether_clipboard_flush_ext
#define AETHER_CLIPBOARD_WATCH aether_clipboard_watch_ext
#else
#include "protocol-dc-client.h"
#define DC_MANAGER_T struct zwlr_data_control_manager_v1
#define DC_DEVICE_T struct zwlr_data_control_device_v1
#define DC_OFFER_T struct zwlr_data_control_offer_v1
#define DC_SOURCE_T struct zwlr_data_control_source_v1
#define DC_DEVICE_LISTENER_T zwlr_data_control_device_v1_listener
#define DC_OFFER_LISTENER_T zwlr_data_control_offer_v1_listener
#define DC_SOURCE_LISTENER_T zwlr_data_control_source_v1_listener
#define dc_manager_get_data_device zwlr_data_control_manager_v1_get_data_device
#define dc_manager_create_data_source zwlr_data_control_manager_v1_create_data_source
#define dc_device_add_listener zwlr_data_control_device_v1_add_listener
#define dc_device_set_selection zwlr_data_control_device_v1_set_selection
#define dc_device_destroy zwlr_data_control_device_v1_destroy
#define dc_offer_add_listener zwlr_data_control_offer_v1_add_listener
#define dc_offer_receive zwlr_data_control_offer_v1_receive
#define dc_offer_destroy zwlr_data_control_offer_v1_destroy
#define dc_source_add_listener zwlr_data_control_source_v1_add_listener
#define dc_source_offer zwlr_data_control_source_v1_offer
#define dc_source_destroy zwlr_data_control_source_v1_destroy
#define AETHER_CLIPBOARD_CREATE aether_clipboard_create_zwlr
#define AETHER_CLIPBOARD_DESTROY aether_clipboard_destroy_zwlr
#define AETHER_CLIPBOARD_READ aether_clipboard_read_zwlr
#define AETHER_CLIPBOARD_WRITE aether_clipboard_write_zwlr
#define AETHER_CLIPBOARD_FLUSH aether_clipboard_flush_zwlr
#define AETHER_CLIPBOARD_WATCH aether_clipboard_watch_zwlr
#endif

#define AETHER_CLIPBOARD_MAX_MIME 16

struct aether_clipboard {
    AetherWaylandCtx *ctx;
    DC_MANAGER_T *mgr;
    DC_DEVICE_T *device;

    /* Most recent offer advertised as the current selection. */
    DC_OFFER_T *current_offer;
    char *current_mimes[AETHER_CLIPBOARD_MAX_MIME];
    int current_mime_count;

    /* Outgoing write: our own source + the data we're serving. */
    DC_SOURCE_T *write_source;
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

/* ——————————————————————————————————————————————————————— */
/* Offer listener: collect advertised MIME types                                 */

static void
offer_handle_offer(void *data, DC_OFFER_T *offer,
    const char *mime_type)
{
    (void)offer;
    struct aether_clipboard *cb = data;
    if (!cb || cb->current_mime_count >= AETHER_CLIPBOARD_MAX_MIME) return;
    cb->current_mimes[cb->current_mime_count++] = strdup(mime_type);
}

static const struct DC_OFFER_LISTENER_T offer_listener = {
    .offer = offer_handle_offer,
};

/* Prefer a plain-text mime type over anything else (images, HTML, custom
 * app formats, etc.) when a selection offers several -- this is what
 * every real desktop clipboard tool does, and it's what a cross-machine
 * text-copy use case actually wants. Falls back to whatever was offered
 * first if there's no recognizable text mime, so non-text-only selections
 * (e.g. images) still work through aether_clipboard_read() by exact mime.
 *
 * Several real apps also disagree on which alias to *ask for* when pasting
 * the same plain-text content -- source_handle_send() below uses
 * is_text_mime() to treat a request for any of these as interchangeable,
 * and write() advertises every alias rather than just the one the data
 * arrived as. */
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

/* Prefer a plain-text mime type over anything else (images, HTML, custom
 * app formats, etc.) when a selection offers several -- this is what
 * every real desktop clipboard tool does, and it's what a cross-machine
 * text-copy use case actually wants. Falls back to whatever was offered
 * first if there's no recognizable text mime, so non-text-only selections
 * (e.g. images) still work through aether_clipboard_read() by exact mime.
 * (TEXT_MIME_PREFERENCE itself and is_text_mime() are declared earlier,
 * right after the struct definition -- source_handle_send needs them
 * well before this point in the file.) */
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
        dc_offer_destroy(cb->current_offer);
        cb->current_offer = NULL;
    }
}

/* ——————————————————————————————————————————————————————— */
/* Device listener: track data_offer / selection / finished                      */

static void
device_handle_data_offer(void *data, DC_DEVICE_T *device,
    DC_OFFER_T *offer)
{
    (void)device;
    struct aether_clipboard *cb = data;
    if (!cb) return;

    /* A new offer object means a new copy/selection cycle is starting.
     * Reset the collected-mimes array *now*, before offer_handle_offer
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

    dc_offer_add_listener(offer, &offer_listener, cb);
}

static void
device_handle_selection(void *data, DC_DEVICE_T *device,
    DC_OFFER_T *offer)
{
    (void)device;
    struct aether_clipboard *cb = data;
    if (!cb) return;

    /* Destroy the previous offer (if any) now that a new one supersedes it. */
    if (cb->current_offer && cb->current_offer != offer) {
        dc_offer_destroy(cb->current_offer);
    }
    cb->current_offer = offer; /* may be NULL if selection was cleared */
    cb->announce_pending = 1;
}

static void
device_handle_finished(void *data, DC_DEVICE_T *device)
{
    (void)device;
    struct aether_clipboard *cb = data;
    if (!cb) return;
    /* Compositor is done with this device object (e.g. seat removed). */
    cb->device = NULL;
}

static void
device_handle_primary_selection(void *data,
    DC_DEVICE_T *device,
    DC_OFFER_T *offer)
{
    (void)data; (void)device; (void)offer;
    /* Primary selection (X11-style middle-click paste) not handled. */
}

static const struct DC_DEVICE_LISTENER_T device_listener = {
    .data_offer = device_handle_data_offer,
    .selection = device_handle_selection,
    .finished = device_handle_finished,
    .primary_selection = device_handle_primary_selection,
};

/* ——————————————————————————————————————————————————————— */
/* Source listener (outgoing writes): serve send() requests                      */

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
source_handle_send(void *data, DC_SOURCE_T *source,
    const char *mime_type, int32_t fd)
{
    (void)source;
    struct aether_clipboard *cb = data;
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
source_handle_cancelled(void *data, DC_SOURCE_T *source)
{
    struct aether_clipboard *cb = data;
    if (!cb) return;
    /* Another client took ownership of the selection; free our copy. */
    if (cb->write_source == source) {
        dc_source_destroy(source);
        cb->write_source = NULL;
        free(cb->write_mime);
        cb->write_mime = NULL;
        free(cb->write_data);
        cb->write_data = NULL;
        cb->write_size = 0;
    }
}

static const struct DC_SOURCE_LISTENER_T source_listener = {
    .send = source_handle_send,
    .cancelled = source_handle_cancelled,
};

/* ——————————————————————————————————————————————————————— */
/* Public API                                                                     */

struct aether_clipboard *
AETHER_CLIPBOARD_CREATE(AetherWaylandCtx *ctx)
{
#ifdef AETHER_DC_EXT
    DC_MANAGER_T *mgr = (DC_MANAGER_T *)ctx->ext_data_control_mgr;
#else
    DC_MANAGER_T *mgr = ctx->data_control_mgr;
#endif
    if (!ctx || !mgr || !ctx->seat) return NULL;

    struct aether_clipboard *cb = calloc(1, sizeof(*cb));
    if (!cb) return NULL;

    cb->ctx = ctx;
    cb->mgr = mgr;
    cb->device = dc_manager_get_data_device(mgr, ctx->seat);
    if (!cb->device) {
        free(cb);
        return NULL;
    }

    dc_device_add_listener(cb->device, &device_listener, cb);
    wl_display_roundtrip(ctx->display);

    return cb;
}

void
AETHER_CLIPBOARD_DESTROY(struct aether_clipboard *cb)
{
    if (!cb) return;

    clear_current_offer(cb);

    if (cb->write_source) dc_source_destroy(cb->write_source);
    free(cb->write_mime);
    free(cb->write_data);

    if (cb->device) dc_device_destroy(cb->device);

    free(cb);
}

uint8_t *
AETHER_CLIPBOARD_READ(struct aether_clipboard *cb, const char *mime, uint32_t *out_size)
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

    dc_offer_receive(cb->current_offer, mime, fds[1]);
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
AETHER_CLIPBOARD_WRITE(struct aether_clipboard *cb, const char *mime,
    const uint8_t *data, uint32_t size)
{
    if (!cb || !cb->device || !cb->mgr || !mime || !data) return false;
    /* A full-screen PNG is a few megabytes. Anything past this is not a
     * paste we should pin in memory or hand to another app in one write. */
    if (size > 32u * 1024u * 1024u) {
        fprintf(stderr, "aether_wayland: refusing clipboard write of %u bytes\n", size);
        return false;
    }

    /* Drop any previous outgoing source before creating a new one. */
    if (cb->write_source) {
        dc_source_destroy(cb->write_source);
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

    cb->write_source = dc_manager_create_data_source(cb->mgr);
    if (!cb->write_source) return false;

    dc_source_add_listener(cb->write_source, &source_listener, cb);
    if (is_text_mime(mime)) {
        /* Advertise every common text-mime alias, not just the one this
         * data happened to arrive as -- see source_handle_send's comment
         * for why a single exact mime silently breaks paste in apps that
         * ask for a different (equally valid) text alias. */
        for (int p = 0; TEXT_MIME_PREFERENCE[p] != NULL; p++) {
            dc_source_offer(cb->write_source, TEXT_MIME_PREFERENCE[p]);
        }
    } else {
        dc_source_offer(cb->write_source, mime);
    }
    dc_device_set_selection(cb->device, cb->write_source);
    wl_display_roundtrip(cb->ctx->display);

    return true;
}

void
AETHER_CLIPBOARD_FLUSH(struct aether_clipboard *cb)
{
    if (!cb || !cb->announce_pending || !cb->callback) return;
    cb->announce_pending = 0;
    const char *mime = pick_preferred_mime(cb);
    fprintf(stderr, "aether_wayland: clipboard mime=%s (%d types)\n",
        mime ? mime : "(none)", cb->current_mime_count);
    cb->callback(mime, cb->callback_user_data);
}

void
AETHER_CLIPBOARD_WATCH(struct aether_clipboard *cb,
    aether_clipboard_callback callback, void *user_data)
{
    if (!cb) return;
    cb->callback = callback;
    cb->callback_user_data = user_data;
}

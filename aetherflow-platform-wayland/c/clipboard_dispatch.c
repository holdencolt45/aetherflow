/**
 * @file clipboard_dispatch.c
 * @brief Picks between the two compiled clipboard.c variants at runtime.
 *
 * KWin only ever advertises ext_data_control_manager_v1; wlroots
 * compositors (Hyprland etc.) only ever advertise the older
 * zwlr_data_control_manager_v1. This is the only file that exposes the
 * plain `aether_clipboard_*` names declared in aether_wayland.h -- the
 * rest of the codebase (and the Rust FFI layer) never needs to know two
 * protocol variants exist.
 */

#include "aether_wayland.h"
#include "clipboard_impl.h"
#include <stdlib.h>

struct aether_clipboard {
    bool is_ext;
    void *impl;
};

struct aether_clipboard *
aether_clipboard_create(AetherWaylandCtx *ctx)
{
    if (!ctx) return NULL;

    struct aether_clipboard *cb = malloc(sizeof(*cb));
    if (!cb) return NULL;

    if (aether_wayland_has_ext_data_control(ctx)) {
        cb->is_ext = true;
        cb->impl = aether_clipboard_create_ext(ctx);
    } else if (aether_wayland_has_data_control(ctx)) {
        cb->is_ext = false;
        cb->impl = aether_clipboard_create_zwlr(ctx);
    } else {
        free(cb);
        return NULL;
    }

    if (!cb->impl) {
        free(cb);
        return NULL;
    }
    return cb;
}

void
aether_clipboard_destroy(struct aether_clipboard *cb)
{
    if (!cb) return;
    if (cb->is_ext) {
        aether_clipboard_destroy_ext(cb->impl);
    } else {
        aether_clipboard_destroy_zwlr(cb->impl);
    }
    free(cb);
}

uint8_t *
aether_clipboard_read(struct aether_clipboard *cb, const char *mime, uint32_t *out_size)
{
    if (!cb) {
        if (out_size) *out_size = 0;
        return NULL;
    }
    return cb->is_ext ? aether_clipboard_read_ext(cb->impl, mime, out_size)
                       : aether_clipboard_read_zwlr(cb->impl, mime, out_size);
}

bool
aether_clipboard_write(struct aether_clipboard *cb, const char *mime,
    const uint8_t *data, uint32_t size)
{
    if (!cb) return false;
    return cb->is_ext ? aether_clipboard_write_ext(cb->impl, mime, data, size)
                       : aether_clipboard_write_zwlr(cb->impl, mime, data, size);
}

void
aether_clipboard_flush(struct aether_clipboard *cb)
{
    if (!cb) return;
    if (cb->is_ext) {
        aether_clipboard_flush_ext(cb->impl);
    } else {
        aether_clipboard_flush_zwlr(cb->impl);
    }
}

void
aether_clipboard_watch(struct aether_clipboard *cb,
    aether_clipboard_callback callback, void *user_data)
{
    if (!cb) return;
    if (cb->is_ext) {
        aether_clipboard_watch_ext(cb->impl, callback, user_data);
    } else {
        aether_clipboard_watch_zwlr(cb->impl, callback, user_data);
    }
}

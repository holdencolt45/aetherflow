#pragma once

#include "aether_wayland.h"

/* Two independently-compiled clipboard backends -- see clipboard.c's
 * AETHER_DC_EXT branch for why this is one source file compiled twice
 * rather than two files. clipboard_dispatch.c is the only caller; each
 * variant's handle is opaque outside its own compiled translation unit,
 * so these all take/return `void *` here even though clipboard.c's own
 * internal `struct aether_clipboard` is concretely typed. */

void *aether_clipboard_create_zwlr(AetherWaylandCtx *ctx);
void aether_clipboard_destroy_zwlr(void *cb);
uint8_t *aether_clipboard_read_zwlr(void *cb, const char *mime, uint32_t *out_size);
bool aether_clipboard_write_zwlr(void *cb, const char *mime, const uint8_t *data, uint32_t size);
void aether_clipboard_flush_zwlr(void *cb);
void aether_clipboard_watch_zwlr(void *cb, aether_clipboard_callback callback, void *user_data);

void *aether_clipboard_create_ext(AetherWaylandCtx *ctx);
void aether_clipboard_destroy_ext(void *cb);
uint8_t *aether_clipboard_read_ext(void *cb, const char *mime, uint32_t *out_size);
bool aether_clipboard_write_ext(void *cb, const char *mime, const uint8_t *data, uint32_t size);
void aether_clipboard_flush_ext(void *cb);
void aether_clipboard_watch_ext(void *cb, aether_clipboard_callback callback, void *user_data);

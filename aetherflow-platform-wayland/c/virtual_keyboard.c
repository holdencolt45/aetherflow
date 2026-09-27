#define _GNU_SOURCE
#include "aether_wayland.h"
#include <wayland-client.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <xkbcommon/xkbcommon.h>

#include "protocol-vk-client.h"

struct AetherVirtualKeyboard {
    struct zwp_virtual_keyboard_v1 *keyboard;
    struct wl_display *display;
    struct xkb_state *xkb_state;
    uint32_t last_depressed;
};

bool aether_keyboard_upload_keymap(AetherVirtualKeyboard *kb,
                                   const uint8_t *data, uint32_t size);

static bool
aether_keyboard_upload_named(AetherVirtualKeyboard *kb,
                             const char *layout, const char *variant)
{
    if (!kb || !kb->keyboard || !layout || !layout[0])
        return false;

    struct xkb_context *xkb_ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    if (!xkb_ctx) return false;

    struct xkb_rule_names names = {
        .rules = NULL,
        .model = NULL,
        .layout = layout,
        .variant = (variant && variant[0]) ? variant : NULL,
        .options = NULL,
    };
    struct xkb_keymap *keymap = xkb_keymap_new_from_names(
        xkb_ctx, &names, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!keymap) {
        xkb_context_unref(xkb_ctx);
        return false;
    }

    char *keymap_str = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
    if (!keymap_str) {
        xkb_keymap_unref(keymap);
        xkb_context_unref(xkb_ctx);
        return false;
    }

    uint32_t size = (uint32_t)strlen(keymap_str) + 1;
    bool ok = aether_keyboard_upload_keymap(kb, (const uint8_t *)keymap_str, size);
    free(keymap_str);
    if (!ok) {
        xkb_keymap_unref(keymap);
        xkb_context_unref(xkb_ctx);
        return false;
    }

    if (kb->xkb_state)
        xkb_state_unref(kb->xkb_state);
    kb->xkb_state = xkb_state_new(keymap);
    xkb_keymap_unref(keymap);
    xkb_context_unref(xkb_ctx);
    return kb->xkb_state != NULL;
}

/**
 * aether_keyboard_upload_default_keymap — generate and upload a standard
 * "us" XKB keymap via libxkbcommon.
 *
 * zwp_virtual_keyboard_v1 REQUIRES a keymap to be uploaded before any
 * key() event is sent (protocol violation otherwise) -- compositors don't
 * necessarily reject the bad key() call outright, they can just silently
 * leave the seat's input state broken (observed on Hyprland: virtual
 * pointer motion sent *after* an un-keymapped key() event stopped moving
 * the cursor at all, with no visible error). Every keyboard created by
 * this driver gets a default US keymap automatically so callers can't
 * forget this and quietly break unrelated input.
 */
static bool
aether_keyboard_upload_default_keymap(AetherVirtualKeyboard *kb)
{
    return aether_keyboard_upload_named(kb, "us", NULL);
}

bool
aether_keyboard_set_layout(AetherVirtualKeyboard *kb,
                           const char *layout, const char *variant)
{
    return aether_keyboard_upload_named(kb, layout, variant);
}

AetherVirtualKeyboard* aether_keyboard_create(AetherWaylandCtx *ctx)
{
    if (!ctx || !ctx->virtual_keyboard_mgr || !ctx->seat)
        return NULL;

    AetherVirtualKeyboard *kb = calloc(1, sizeof(*kb));
    if (!kb)
        return NULL;

    kb->keyboard = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(
        ctx->virtual_keyboard_mgr, ctx->seat);

    if (!kb->keyboard) {
        free(kb);
        return NULL;
    }

    kb->display = ctx->display;

    if (!aether_keyboard_upload_default_keymap(kb)) {
        /* Not fatal -- some xkbcommon environments may fail to compile a
         * keymap (missing data files etc.), but callers who then send
         * key() events without ever calling aether_keyboard_upload_keymap()
         * themselves will hit the exact protocol violation this exists to
         * prevent. Surface it loudly rather than pretending success. */
        fprintf(stderr,
            "aether_wayland: WARNING - failed to upload default keymap; "
            "key() events will violate zwp_virtual_keyboard_v1 protocol "
            "until aether_keyboard_upload_keymap() is called manually\n");
    }

    return kb;
}

void aether_keyboard_destroy(AetherVirtualKeyboard *kb)
{
    if (!kb) return;
    if (kb->xkb_state)
        xkb_state_unref(kb->xkb_state);
    if (kb->keyboard)
        zwp_virtual_keyboard_v1_destroy(kb->keyboard);
    free(kb);
}

void aether_keyboard_key(AetherVirtualKeyboard *kb, uint32_t time, uint32_t key, bool pressed)
{
    if (!kb || !kb->keyboard) return;

    /* XKB keycodes are evdev+8. Publish the mask before the key so a
     * Shift+/ or Super bind sees the modifier already down. */
    if (kb->xkb_state) {
        xkb_state_update_key(kb->xkb_state, key + 8,
            pressed ? XKB_KEY_DOWN : XKB_KEY_UP);
        uint32_t depressed = xkb_state_serialize_mods(kb->xkb_state, XKB_STATE_MODS_DEPRESSED);
        uint32_t latched = xkb_state_serialize_mods(kb->xkb_state, XKB_STATE_MODS_LATCHED);
        uint32_t locked = xkb_state_serialize_mods(kb->xkb_state, XKB_STATE_MODS_LOCKED);
        uint32_t group = xkb_state_serialize_layout(kb->xkb_state, XKB_STATE_LAYOUT_EFFECTIVE);
        zwp_virtual_keyboard_v1_modifiers(kb->keyboard, depressed, latched, locked, group);
        if (depressed != kb->last_depressed) {
            fprintf(stderr, "aether_wayland: modifiers depressed=0x%x key=%u pressed=%d\n",
                depressed, key, pressed ? 1 : 0);
            kb->last_depressed = depressed;
        }
    }

    uint32_t state = pressed ? 1 : 0;
    zwp_virtual_keyboard_v1_key(kb->keyboard, time, key, state);
    if (kb->display) wl_display_flush(kb->display);
}

/* Change only the `clear` lock bits (to the value in `set`), keeping held
 * and latched modifiers, other locks, and the layout group as they are. */
static void
apply_locked_mods(AetherVirtualKeyboard *kb, uint32_t clear, uint32_t set)
{
    struct xkb_state *st = kb->xkb_state;
    uint32_t depressed = xkb_state_serialize_mods(st, XKB_STATE_MODS_DEPRESSED);
    uint32_t latched = xkb_state_serialize_mods(st, XKB_STATE_MODS_LATCHED);
    uint32_t locked = xkb_state_serialize_mods(st, XKB_STATE_MODS_LOCKED);
    uint32_t dep_group = xkb_state_serialize_layout(st, XKB_STATE_LAYOUT_DEPRESSED);
    uint32_t lat_group = xkb_state_serialize_layout(st, XKB_STATE_LAYOUT_LATCHED);
    uint32_t lock_group = xkb_state_serialize_layout(st, XKB_STATE_LAYOUT_LOCKED);

    locked = (locked & ~clear) | (set & clear);
    xkb_state_update_mask(st, depressed, latched, locked, dep_group, lat_group, lock_group);

    uint32_t group = xkb_state_serialize_layout(st, XKB_STATE_LAYOUT_EFFECTIVE);
    zwp_virtual_keyboard_v1_modifiers(kb->keyboard, depressed, latched, locked, group);
    if (kb->display) wl_display_flush(kb->display);
}

/**
 * aether_keyboard_set_locked_modifiers — force this keyboard's Num Lock /
 * Caps Lock state to match the real host keyboard.
 *
 * kb->xkb_state starts fresh (both unlocked) whenever the keyboard is
 * created, same as a brand-new physical keyboard would -- it only tracks
 * *changes* forwarded through key(), never the host's ambient state at
 * connect time. Without this, whether the numpad types digits or sends
 * navigation escapes depends on how many times Num Lock happened to be
 * toggled before the session started, not on the host's actual current
 * state. The host forwards this on every modifier change, not just at
 * handoff, so it must leave held modifiers (Shift, Ctrl...) alone.
 */
void aether_keyboard_set_locked_modifiers(AetherVirtualKeyboard *kb, bool num_lock, bool caps_lock)
{
    if (!kb || !kb->keyboard || !kb->xkb_state) return;

    /* Same "evdev" XKB rules bit positions as edge_capture.c's capture
     * side: Lock (Caps) = bit 1, Mod2 (Num) = bit 4. */
    const uint32_t caps_bit = 1u << 1, num_bit = 1u << 4;
    uint32_t set = (caps_lock ? caps_bit : 0) | (num_lock ? num_bit : 0);
    apply_locked_mods(kb, caps_bit | num_bit, set);
}

/**
 * Upload a keymap using a memfd.
 *
 * This is a production-grade implementation that:
 *   1. Creates a memfd
 *   2. Writes the provided keymap data to it
 *   3. Uploads it via zwp_virtual_keyboard_v1_keymap()
 */
bool aether_keyboard_upload_keymap(AetherVirtualKeyboard *kb,
                                   const uint8_t *data, uint32_t size)
{
    if (!kb || !kb->keyboard || !data || size == 0)
        return false;

    int fd = memfd_create("aether-keymap", MFD_CLOEXEC);
    if (fd < 0)
        return false;

    if (ftruncate(fd, size) != 0) {
        close(fd);
        return false;
    }

    void *ptr = mmap(NULL, size, PROT_WRITE, MAP_SHARED, fd, 0);
    if (ptr == MAP_FAILED) {
        close(fd);
        return false;
    }

    memcpy(ptr, data, size);
    munmap(ptr, size);

    /* Format 1 = XKB keymap file. NOTE: protocol arg order is
     * (format, fd, size) -- NOT (format, size, fd). Getting this backwards
     * passes `size` where libwayland expects the fd, producing a bogus fd
     * number that fails to dup() inside the marshal call. */
    zwp_virtual_keyboard_v1_keymap(kb->keyboard, 1, fd, size);
    /* IMPORTANT: libwayland doesn't dup() the fd until the request is
     * actually written to the socket in wl_display_flush() -- closing it
     * immediately after the marshal call (before any flush happens) can
     * race and hand the compositor a bad fd. Flush synchronously first. */
    if (kb->display) wl_display_flush(kb->display);
    close(fd);

    return true;
}

void aether_keyboard_set_numlock(AetherVirtualKeyboard *kb, bool on)
{
    if (!kb || !kb->keyboard || !kb->xkb_state)
        return;
    struct xkb_keymap *keymap = xkb_state_get_keymap(kb->xkb_state);
    xkb_mod_index_t idx = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_NUM);
    if (idx == XKB_MOD_INVALID)
        return;
    xkb_mod_mask_t mask = (xkb_mod_mask_t)(1u << idx);
    apply_locked_mods(kb, mask, on ? mask : 0);
}
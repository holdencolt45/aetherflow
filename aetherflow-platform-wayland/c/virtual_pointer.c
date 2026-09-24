#include "aether_wayland.h"
#include <wayland-client.h>
#include <stdlib.h>
#include "protocol-vp-client.h"   // generated header (in include/)

struct AetherVirtualPointer {
    struct zwlr_virtual_pointer_v1 *pointer;
    struct wl_seat *seat;   // kept for reference
    struct wl_display *display;
};

AetherVirtualPointer* aether_pointer_create(AetherWaylandCtx *ctx) {
    if (!ctx || !ctx->virtual_pointer_mgr || !ctx->seat)
        return NULL;

    AetherVirtualPointer *ptr = calloc(1, sizeof(*ptr));
    if (!ptr)
        return NULL;

    ptr->pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(
        ctx->virtual_pointer_mgr, ctx->seat);

    if (!ptr->pointer) {
        free(ptr);
        return NULL;
    }

    ptr->seat = ctx->seat;
    ptr->display = ctx->display;
    return ptr;
}

void aether_pointer_destroy(AetherVirtualPointer *ptr) {
    if (!ptr) return;
    if (ptr->pointer)
        zwlr_virtual_pointer_v1_destroy(ptr->pointer);
    free(ptr);
}

void aether_pointer_motion(AetherVirtualPointer *ptr, uint32_t time, double dx, double dy) {
    if (!ptr || !ptr->pointer) return;
    zwlr_virtual_pointer_v1_motion(ptr->pointer, time, wl_fixed_from_double(dx), wl_fixed_from_double(dy));
}

void aether_pointer_motion_absolute(AetherVirtualPointer *ptr, uint32_t time,
    uint32_t x, uint32_t y, uint32_t x_extent, uint32_t y_extent) {
    if (!ptr || !ptr->pointer || x_extent == 0 || y_extent == 0) return;
    zwlr_virtual_pointer_v1_motion_absolute(ptr->pointer, time, x, y, x_extent, y_extent);
}

void aether_pointer_button(AetherVirtualPointer *ptr, uint32_t time, uint32_t button, bool pressed) {
    if (!ptr || !ptr->pointer) return;

    enum wl_pointer_button_state state = pressed
        ? WL_POINTER_BUTTON_STATE_PRESSED
        : WL_POINTER_BUTTON_STATE_RELEASED;

    zwlr_virtual_pointer_v1_button(ptr->pointer, time, button, state);
}

void aether_pointer_frame(AetherVirtualPointer *ptr) {
    if (!ptr || !ptr->pointer) return;
    zwlr_virtual_pointer_v1_frame(ptr->pointer);
    if (ptr->display) wl_display_flush(ptr->display);
}

void aether_pointer_axis(AetherVirtualPointer *ptr, uint32_t time, double dx, double dy) {
    if (!ptr || !ptr->pointer) return;

    if (dx != 0.0) {
        zwlr_virtual_pointer_v1_axis(ptr->pointer, time,
            WL_POINTER_AXIS_HORIZONTAL_SCROLL, wl_fixed_from_double(dx));
    }
    if (dy != 0.0) {
        zwlr_virtual_pointer_v1_axis(ptr->pointer, time,
            WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(dy));
    }
}
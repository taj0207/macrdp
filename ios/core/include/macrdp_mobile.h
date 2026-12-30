// C API of macrdp-mobile-core (src/ffi.rs). Keep in sync.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

typedef struct MrcSession MrcSession;

enum { MRC_EVENT_CONNECTED = 1, MRC_EVENT_FRAME = 2, MRC_EVENT_DISCONNECTED = 3,
       MRC_EVENT_AUDIO = 4, MRC_EVENT_CLIPBOARD = 5 };

// Runs on the session thread. CONNECTED: a = width, b = height, msg = the server's key fingerprint.
// DISCONNECTED: msg = reason, a = 1 if the link broke and connecting again makes sense;
// a = 2 if the server's key is not known_key, msg = its fingerprint (nothing was sent to it).
// AUDIO: msg = a bytes of 16-bit little-endian stereo PCM at 44.1 kHz. CLIPBOARD: text was copied on
// the Mac, msg = a bytes of UTF-8. Neither ends in a NUL, and both are gone when the callback returns.
typedef void (*mrc_event_cb)(void *ctx, int32_t kind, uint32_t a, uint32_t b, const char *msg);

MrcSession *mrc_connect(const char *host, uint16_t port, const char *user, const char *pass,
                        uint16_t width, uint16_t height,
                        const char *known_key, // NULL = first time
                        mrc_event_cb cb, void *ctx);
void mrc_mouse_move(MrcSession *s, uint16_t x, uint16_t y);
void mrc_mouse_button(MrcSession *s, uint8_t button, bool down); // 0 left, 1 middle, 2 right
void mrc_wheel(MrcSession *s, bool vertical, int16_t units);    // 120 = one notch, + = up
void mrc_key(MrcSession *s, uint16_t scancode, bool down);       // set-1, 0xE0xx = extended
void mrc_unicode(MrcSession *s, uint32_t ch, bool down);
bool mrc_copy_frame(MrcSession *s, uint8_t *dst, size_t cap, uint16_t *w, uint16_t *h, uint64_t *seq);
void mrc_close(MrcSession *s); // disconnects and frees; DISCONNECTED still follows

#include "legacy.h"
#include <unistd.h>
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
CGError legacy_mouse(CGPoint p, bool down) {
    CGSetLocalEventsSuppressionInterval(0.0);
    return CGPostMouseEvent(p, true, 3, down, false, false);
}
CGError legacy_click(CGPoint p) {
    CGError e = CGPostMouseEvent(p, true, 1, true);
    usleep(50000);
    return e ? e : CGPostMouseEvent(p, true, 1, false);
}
CGError legacy_key(CGCharCode ch, CGKeyCode code) {
    CGError e = CGPostKeyboardEvent(ch, code, true);
    usleep(30000);
    return e ? e : CGPostKeyboardEvent(ch, code, false);
}

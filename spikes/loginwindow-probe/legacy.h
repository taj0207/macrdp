#include <CoreGraphics/CoreGraphics.h>
// Swift cannot call C variadics; CGPostMouseEvent is one (what Chrome Remote Desktop uses before macOS 27).
CGError legacy_mouse(CGPoint p, bool down);
CGError legacy_click(CGPoint p);
CGError legacy_key(CGCharCode ch, CGKeyCode code);

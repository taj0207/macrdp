#import <XCTest/XCTest.h>

/// Slide `count` fingers, spaced 60 pt apart, from `from` by `by` (screen points). Each finger
/// lands and lifts `stagger` seconds after the previous one, as real fingers do. XCTest has no
/// public API for this; it goes through the event-record classes XCUITest itself uses.
void MultiTouchSlide(NSInteger count, CGPoint from, CGVector by, NSTimeInterval stagger, NSTimeInterval duration);

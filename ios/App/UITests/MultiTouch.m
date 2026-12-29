#import "MultiTouch.h"

@interface XCPointerEventPath : NSObject
- (instancetype)initForTouchAtPoint:(CGPoint)point offset:(NSTimeInterval)offset;
- (void)moveToPoint:(CGPoint)point atOffset:(NSTimeInterval)offset;
- (void)liftUpAtOffset:(NSTimeInterval)offset;
@end

@interface XCSynthesizedEventRecord : NSObject
- (instancetype)initWithName:(NSString *)name interfaceOrientation:(UIInterfaceOrientation)orientation;
- (void)addPointerEventPath:(XCPointerEventPath *)path;
- (BOOL)synthesizeWithError:(NSError **)error;
@end

void MultiTouchSlide(NSInteger count, CGPoint from, CGVector by, NSTimeInterval stagger, NSTimeInterval duration) {
    XCSynthesizedEventRecord *record = [[NSClassFromString(@"XCSynthesizedEventRecord") alloc]
        initWithName:@"slide" interfaceOrientation:UIInterfaceOrientationPortrait];
    for (NSInteger i = 0; i < count; i++) {
        CGPoint p = CGPointMake(from.x + 60 * i, from.y);
        NSTimeInterval t = stagger * i;
        XCPointerEventPath *path = [[NSClassFromString(@"XCPointerEventPath") alloc] initForTouchAtPoint:p offset:t];
        int steps = duration / 0.015;
        for (int step = 1; step <= steps; step++) {
            CGFloat f = (CGFloat)step / steps;
            [path moveToPoint:CGPointMake(p.x + by.dx * f, p.y + by.dy * f) atOffset:t + 0.02 + 0.015 * step];
        }
        [path liftUpAtOffset:t + 0.04 + duration];
        [record addPointerEventPath:path];
    }
    NSError *error = nil;
    XCTAssertTrue([record synthesizeWithError:&error], @"%@", error);
}

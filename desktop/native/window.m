// AppKit window effects and resizing stay local to pico. No persistent defaults.
#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

void pico_window_prepare(void) {
    @autoreleasepool {
        // AppKit reads this during application startup, before it creates windows.
        [NSUserDefaults.standardUserDefaults registerDefaults:@{@"NSConvolutionOverride1": @10}];
    }
}

void pico_window_style(void *view, double dx, double dy) {
    NSWindow *window = ((__bridge NSView *)view).window;
    if (!window) return;
    NSAppearance *dark = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    if (window.appearance != dark) window.appearance = dark;
    if (window.titlebarSeparatorStyle != NSTitlebarSeparatorStyleNone)
        window.titlebarSeparatorStyle = NSTitlebarSeparatorStyleNone;
    NSSize step = NSMakeSize(dx,dy);
    if (!NSEqualSizes(step,window.contentResizeIncrements)) window.contentResizeIncrements = step;
}

// AppKit computes draggable titlebar regions before GPUI dispatches mouseDown.
// Only the controls own this transparent hit view. The blank titlebar retains
// its normal window drag and the traffic lights keep their native hit targets.
@interface PicoTabControls : NSView
@property(nonatomic, weak) NSView *target;
@end

@implementation PicoTabControls
- (BOOL)mouseDownCanMoveWindow { return NO; }
- (BOOL)acceptsFirstMouse:(NSEvent *)e { return [self.target acceptsFirstMouse:e]; }
- (void)mouseDown:(NSEvent *)e { [self.target mouseDown:e]; }
- (void)mouseDragged:(NSEvent *)e { [self.target mouseDragged:e]; }
- (void)mouseUp:(NSEvent *)e { [self.target mouseUp:e]; }
- (void)mouseMoved:(NSEvent *)e { [self.target mouseMoved:e]; }
- (void)rightMouseDown:(NSEvent *)e { [self.target rightMouseDown:e]; }
- (void)rightMouseUp:(NSEvent *)e { [self.target rightMouseUp:e]; }
- (void)otherMouseDown:(NSEvent *)e { [self.target otherMouseDown:e]; }
- (void)otherMouseUp:(NSEvent *)e { [self.target otherMouseUp:e]; }
- (void)scrollWheel:(NSEvent *)e { [self.target scrollWheel:e]; }
@end

void pico_tab_controls(void *view, double left, double right, double height) {
    NSView *target = (__bridge NSView *)view;
    NSView *bar = [target.window standardWindowButton:NSWindowCloseButton].superview;
    if (!bar) return;
    PicoTabControls *controls = nil;
    for (NSView *child in bar.subviews) {
        if ([child isKindOfClass:PicoTabControls.class]) {
            controls = (PicoTabControls *)child;
            break;
        }
    }
    if (!controls) {
        controls = [[PicoTabControls alloc] initWithFrame:NSZeroRect];
        controls.target = target;
        [bar addSubview:controls];
    }
    NSRect rect = NSMakeRect(left, NSMaxY(target.bounds) - height, right - left, height);
    NSRect frame = [bar convertRect:rect fromView:target];
    if (!NSEqualRects(controls.frame, frame)) controls.frame = frame;
}

bool pico_window_resizing(void *view) {
    return ((__bridge NSView *)view).inLiveResize;
}

// GPUI bounds are relative to each display. Resolve the actual front window
// in AppKit screen space, then convert the release into its content coordinates.
static NSPoint screenPoint(NSView *view, double x, double y) {
    NSPoint p = NSMakePoint(x, view.bounds.size.height - y);
    return [view.window convertPointToScreen:[view convertPoint:p toView:nil]];
}

static NSWindow *tabDestination(NSView *source, NSPoint p) {
    NSInteger number = [NSWindow windowNumberAtPoint:p belowWindowWithWindowNumber:0];
    NSWindow *window = [NSApp windowWithWindowNumber:number];
    if (!window || window == source.window || window.isMiniaturized || window.attachedSheet
        || window.class != source.window.class) return nil;
    return window;
}

NSInteger pico_tab_target(void *source, double *x, double *y) {
    NSView *view = (__bridge NSView *)source;
    NSPoint p = screenPoint(view, *x, *y);
    NSWindow *window = tabDestination(view, p);
    if (!window) return 0;
    NSView *content = window.contentView;
    NSPoint local = [content convertPoint:[window convertPointFromScreen:p] fromView:nil];
    *x = local.x;
    *y = content.bounds.size.height - local.y;
    return window.windowNumber;
}

NSInteger pico_window_number(void *view) {
    return ((__bridge NSView *)view).window.windowNumber;
}

void pico_offset_window(void *source, void *destination) {
    NSWindow *from = ((__bridge NSView *)source).window;
    NSWindow *to = ((__bridge NSView *)destination).window;
    if (!from.screen || !to) return;
    NSRect area = from.screen.visibleFrame;
    CGFloat x = MIN(MAX(NSMinX(from.frame) + 40, NSMinX(area)), NSMaxX(area) - 128);
    CGFloat y = MAX(MIN(NSMaxY(from.frame) - 40, NSMaxY(area)), NSMinY(area) + 128);
    dispatch_async(dispatch_get_main_queue(), ^{
        if (to.isVisible) [to setFrameTopLeftPoint:NSMakePoint(x, y)];
    });
}

// A non-activating preview can follow the grabbed pointer outside its window.
@interface PicoTabPreview : NSPanel
@property(nonatomic, strong) NSTextField *label;
@property(nonatomic) BOOL merging;
@end
@implementation PicoTabPreview
@end

void *pico_tab_preview(const char *title) {
    PicoTabPreview *panel = [[PicoTabPreview alloc] initWithContentRect:NSMakeRect(0,0,182,30)
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.ignoresMouseEvents = YES;
    panel.level = NSFloatingWindowLevel;
    panel.hasShadow = YES;
    panel.releasedWhenClosed = NO;
    panel.contentView.wantsLayer = YES;
    panel.contentView.layer.backgroundColor = [NSColor colorWithWhite:0.32 alpha:0.95].CGColor;
    panel.contentView.layer.cornerRadius = 7;
    NSTextField *label = [NSTextField labelWithString:[NSString stringWithUTF8String:title]];
    label.alignment = NSTextAlignmentCenter;
    label.textColor = NSColor.whiteColor;
    label.lineBreakMode = NSLineBreakByTruncatingMiddle;
    label.frame = NSMakeRect(8,5,166,19);
    [panel.contentView addSubview:label];
    panel.title = label.stringValue;
    panel.label = label;
    return (__bridge_retained void *)panel;
}

void pico_move_preview(void *preview, void *view, double x, double y) {
    PicoTabPreview *panel = (__bridge PicoTabPreview *)preview;
    NSView *source = (__bridge NSView *)view;
    NSPoint p = screenPoint(source, x, y);
    [panel setFrameTopLeftPoint:NSMakePoint(p.x - 91, p.y - 10)];
    BOOL merging = tabDestination(source, p) != nil;
    if (panel.merging != merging) {
        panel.merging = merging;
        panel.label.stringValue = merging ? @"并入此窗口" : panel.title;
        panel.label.textColor = merging
            ? [NSColor colorWithRed:0.67 green:0.86 blue:0.61 alpha:1] : NSColor.whiteColor;
    }
    if (!panel.visible) [panel orderFront:nil];
}

void pico_close_preview(void *preview) {
    NSPanel *panel = (__bridge_transfer NSPanel *)preview;
    [panel orderOut:nil];
    [panel close];
}

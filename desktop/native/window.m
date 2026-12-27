// AppKit window effects and resizing stay local to pico. No persistent defaults.
#import <AppKit/AppKit.h>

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

bool pico_window_resizing(void *view) {
    return ((__bridge NSView *)view).inLiveResize;
}

#import <AppKit/AppKit.h>
#include <assert.h>
#include "../desktop.h"

@interface Shell : NSObject <NSApplicationDelegate> @end
@implementation Shell
- (BOOL)applicationShouldHandleReopen:(NSApplication *)app hasVisibleWindows:(BOOL)visible {
    return !visible;
}
@end
static int count;
static void request(void) { ++count; }
int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        Shell *shell = [Shell new]; NSApp.delegate = shell;
        assert(sr_desktop_install(request));
        assert(NSApp.delegate == shell);
        assert([NSApp.delegate applicationShouldTerminate:NSApp] == NSTerminateCancel && count == 1);
        assert([NSApp.delegate applicationShouldHandleReopen:NSApp hasVisibleWindows:NO]);
        sr_desktop_uninstall();
        assert([NSApp.delegate applicationShouldTerminate:NSApp] == NSTerminateNow);
        puts("OK: Dock Quit intercepted without replacing Tao's reopen handler");
    }
}

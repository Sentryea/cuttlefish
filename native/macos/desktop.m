#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include "desktop.h"

static void (*onQuit)(void);

static NSApplicationTerminateReply requestQuit(id self, SEL selector, NSApplication *app) {
    (void)self; (void)selector; (void)app;
    if (!onQuit) return NSTerminateNow;
    onQuit();
    return NSTerminateCancel;
}

bool sr_desktop_install(void (*callback)(void)) {
    id<NSApplicationDelegate> delegate = NSApp.delegate;
    Class cls = object_getClass(delegate);
    if (!cls || !callback) return false;
    SEL selector = @selector(applicationShouldTerminate:);
    Method existing = class_getInstanceMethod(cls, selector);
    if (existing && method_getImplementation(existing) != (IMP)requestQuit) return false;
    NSString *signature = [NSString stringWithFormat:@"%s@:@", @encode(NSApplicationTerminateReply)];
    if (!existing && !class_addMethod(cls, selector, (IMP)requestQuit, signature.UTF8String)) return false;
    onQuit = callback;
    // AppKit caches optional methods. Preserve Tao's delegate and reopen path.
    NSApp.delegate = nil;
    NSApp.delegate = delegate;
    return true;
}

void sr_desktop_uninstall(void) { onQuit = NULL; }

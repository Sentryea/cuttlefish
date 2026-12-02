#import <WebKit/WebKit.h>

typedef void (*SnapshotReply)(void *, const void *, size_t, const char *);

// Capture the composited view so SVG edges, grid layout and native fonts agree with the window.
void sr_snapshot_png(void *view, SnapshotReply reply, void *context) {
    WKWebView *webView = (__bridge WKWebView *)view;
    WKSnapshotConfiguration *config = [WKSnapshotConfiguration new];
    config.afterScreenUpdates = YES;
    // WK renders snapshotWidth points at backing scale. Export one pixel per window point.
    CGFloat scale = webView.window.backingScaleFactor;
    if (scale > 1) config.snapshotWidth = @(NSWidth(webView.bounds) / scale);
    [webView takeSnapshotWithConfiguration:config completionHandler:^(NSImage *image, NSError *error) {
        NSData *png = nil;
        if (image) {
            CGImageRef pixels = [image CGImageForProposedRect:NULL context:nil hints:nil];
            if (pixels) {
                NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithCGImage:pixels];
                png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
            }
        }
        reply(context, png.bytes, png.length, error.localizedDescription.UTF8String);
    }];
}

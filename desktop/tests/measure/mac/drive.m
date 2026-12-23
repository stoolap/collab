// Trial-only bridge. Inspect only this app and send mouse events only to its key window.
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#import <dlfcn.h>

static NSString *dir;
static dispatch_source_t timer;
static void answer(int n, NSString *text) {
  [text writeToFile:[dir stringByAppendingFormat:@"/out-%d", n] atomically:YES encoding:NSUTF8StringEncoding error:nil];
}
static void collect(NSView *view, NSMutableArray<WKWebView *> *pages) {
  if ([view isKindOfClass:WKWebView.class]) { [pages addObject:(WKWebView *)view]; return; }
  for (NSView *child in view.subviews) collect(child, pages);
}
// Sample only the specified window. Downsample every frame to a 110 x 60 grey image.
static void watch(int n, CGWindowID id, double seconds) {
  CGImageRef (*image)(CGRect, uint32_t, uint32_t, uint32_t) = dlsym(RTLD_DEFAULT, "CGWindowListCreateImage");
  if (!image) { answer(n, @"not measured: no window image call"); return; }
  answer(n, @"ok");
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    NSMutableData *all = [NSMutableData data];
    CGColorSpaceRef grey = CGColorSpaceCreateDeviceGray();
    for (NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds]; end.timeIntervalSinceNow > 0;) @autoreleasepool {
      CGImageRef frame = image(CGRectNull, kCGWindowListOptionIncludingWindow, id,
          kCGWindowImageBoundsIgnoreFraming | kCGWindowImageNominalResolution);
      uint8_t small[6600] = {0};
      if (frame) {
        CGContextRef context = CGBitmapContextCreate(small, 110, 60, 8, 110, grey, 0);
        CGContextSetInterpolationQuality(context, kCGInterpolationMedium);
        CGContextDrawImage(context, CGRectMake(0, 0, 110, 60), frame);
        CGContextRelease(context);
        CGImageRelease(frame);
      }
      [all appendBytes:small length:sizeof small];
      usleep(4000);
    }
    CGColorSpaceRelease(grey);
    [all writeToFile:[dir stringByAppendingString:@"/movie.raw"] atomically:YES];
  });
}

static void act(int n, NSString *input) {
  NSRange bar = [input rangeOfString:@"|"];
  if (bar.location == NSNotFound) { answer(n, @"no command"); return; }
  NSString *op = [input substringToIndex:bar.location], *text = [input substringFromIndex:bar.location + 1];
  static NSString *wanted;
  if ([op isEqual:@"window"]) { wanted = text; answer(n, @"ok"); return; }
  NSWindow *window = nil;
  NSMutableArray<WKWebView *> *pages = nil;
  for (NSWindow *candidate in NSApp.windows) {
    if (!candidate.visible || (wanted.length && ![candidate.title hasPrefix:wanted])) continue;
    NSMutableArray<WKWebView *> *found = [NSMutableArray array];
    collect(candidate.contentView, found);
    if (!found.count) continue;
    window = candidate;
    pages = found;
    if (candidate == NSApp.keyWindow) break;
  }
  if (!window) { answer(n, @"no window"); return; }
  if ([op isEqual:@"front"]) { answer(n, @"ok"); return; }
  if ([op isEqual:@"ready"]) { answer(n, window == NSApp.keyWindow ? @"ok" : @"no key window"); return; }
  if ([op isEqual:@"key"]) { [NSApp activateIgnoringOtherApps:YES]; [window makeKeyAndOrderFront:nil]; answer(n, @"ok"); return; }
  if (!NSApp.active || window != NSApp.keyWindow) { answer(n, @"not front"); return; }
  if ([op isEqual:@"theme"]) {
    NSApp.appearance = [NSAppearance appearanceNamed:[text isEqual:@"dark"] ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua];
  } else if ([op isEqual:@"watch"]) {
    watch(n, (CGWindowID)window.windowNumber, text.doubleValue);
    return;
  } else if ([op isEqual:@"id"]) {
    answer(n, [@(window.windowNumber) stringValue]);
    return;
  } else if ([op isEqual:@"bounds"]) {
    answer(n, [NSString stringWithFormat:@"title:%@ content:%@", window.title, NSStringFromSize(window.contentView.bounds.size)]);
    return;
  } else if ([op isEqual:@"click"]) {
    NSArray *at = [text componentsSeparatedByString:@","];
    NSPoint point = NSMakePoint([at[0] doubleValue], window.contentView.bounds.size.height - [at[1] doubleValue]);
    void (^send)(NSEventType) = ^(NSEventType type) {
      [window sendEvent:[NSEvent mouseEventWithType:type location:point modifierFlags:0 timestamp:NSProcessInfo.processInfo.systemUptime
          windowNumber:window.windowNumber context:nil eventNumber:0 clickCount:1 pressure:1]];
    };
    send(NSEventTypeLeftMouseDown);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 80 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
      if (!NSApp.active || window != NSApp.keyWindow) { answer(n, @"not front"); return; }
      send(NSEventTypeLeftMouseUp);
      answer(n, @"ok");
    });
    return;
  } else if ([op hasPrefix:@"js-"]) {
    NSMutableArray<WKWebView *> *which = [NSMutableArray array];
    for (WKWebView *page in pages) {
      BOOL row = [page.URL.path isEqual:@"/tabs.html"];
      if ([op isEqual:@"js-row"] ? row : !row && page.hidden == [op isEqual:@"js-hidden"]) [which addObject:page];
    }
    if (!which.count) { answer(n, @"no page"); return; }
    NSMutableArray *values = [NSMutableArray array];
    for (WKWebView *page in which) [page evaluateJavaScript:text completionHandler:^(id value, NSError *error) {
      [values addObject:error ? error.description : [value description] ?: @"none"];
      if (values.count == which.count) answer(n, [values componentsJoinedByString:@"\n"]);
    }];
    return;
  }
  answer(n, @"ok");
}

__attribute__((constructor)) static void start(void) {
  unsetenv("DYLD_INSERT_LIBRARIES");
  const char *path = getenv("TRIAL_NATIVE");
  if (!path || strcmp(getprogname(), "collab-desktop")) return;
  dir = @(path);
  static int next = 1;
  timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, dispatch_get_main_queue());
  dispatch_source_set_timer(timer, DISPATCH_TIME_NOW, 10 * NSEC_PER_MSEC, 2 * NSEC_PER_MSEC);
  dispatch_source_set_event_handler(timer, ^{
    NSString *input = [NSString stringWithContentsOfFile:[dir stringByAppendingFormat:@"/in-%d", next] encoding:NSUTF8StringEncoding error:nil];
    if (input) act(next++, input);
  });
  dispatch_resume(timer);
}

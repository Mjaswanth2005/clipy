// Moves Clipy's windows by hand where macOS ignores the system drag.
//
// Tauri's startDragging() and data-tauri-drag-region both end in
// -[NSWindow performWindowDragWithEvent:]. On macOS 27 that call does nothing:
// AppKit logs "Window move completed without beginning" and the window stays
// put, even for a plain NSWindow passing its own mouseDown (seen on 27.2.1).
// Overriding it on tao's window class covers every window dragged that way:
// the camera bubble, the recording dock, the recorder, Settings and Notes.
#import <AppKit/AppKit.h>
#import <objc/runtime.h>

static id gDragMonitor;
static __weak NSWindow *gPressedWindow;
static NSPoint gPressedAt;

// Where the window goes so the pointer stays on the spot it grabbed. The top
// edge stops at the menu bar, as in a system drag; other edges may go off screen.
NSPoint clipy_window_drag_origin(NSPoint pointer, NSPoint grab, double height, double top) {
    return NSMakePoint(pointer.x - grab.x, MIN(pointer.y - grab.y, top - height));
}

static double topOfScreenAt(NSPoint pointer) {
    for (NSScreen *screen in NSScreen.screens) {
        if (NSMouseInRect(pointer, screen.frame, NO)) return NSMaxY(screen.visibleFrame);
    }
    return CGFLOAT_MAX;
}

static void followPointer(NSWindow *window, NSPoint grab) {
    NSPoint pointer = NSEvent.mouseLocation;
    [window setFrameOrigin:clipy_window_drag_origin(pointer, grab, window.frame.size.height,
                                                    topOfScreenAt(pointer))];
}

static void endDrag(void) {
    if (gDragMonitor) [NSEvent removeMonitor:gDragMonitor];
    gDragMonitor = nil;
}

static void performWindowDrag(NSWindow *self, SEL _cmd, NSEvent *event) {
    endDrag();
    // The webview asks over IPC, so a quick click can be over by now.
    if (!(NSEvent.pressedMouseButtons & 1)) return;

    // For the same reason the pointer may have moved on since the press.
    NSPoint grab = gPressedAt;
    if (gPressedWindow != self) {
        NSPoint pointer = NSEvent.mouseLocation;
        grab = NSMakePoint(pointer.x - self.frame.origin.x, pointer.y - self.frame.origin.y);
    }

    __weak NSWindow *weakWindow = self;
    NSEventMask mask = NSEventMaskLeftMouseDragged | NSEventMaskLeftMouseUp | NSEventMaskLeftMouseDown;
    gDragMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:mask handler:^NSEvent *(NSEvent *next) {
        NSWindow *window = weakWindow;
        if (!window || next.type != NSEventTypeLeftMouseDragged) {
            endDrag();
            return next;
        }
        followPointer(window, grab);
        return nil;
    }];
}

// 1 when installed, 0 when this macOS still drags by itself, -1 when tao's
// window class is missing. Main thread, once, after the first window exists.
int clipy_install_window_drag(void) {
    if (@available(macOS 27.0, *)) {
        Class windowClass = NSClassFromString(@"TaoWindow");
        if (!windowClass) return -1;
        SEL selector = @selector(performWindowDragWithEvent:);
        Method original = class_getInstanceMethod(windowClass, selector);
        class_replaceMethod(windowClass, selector, (IMP)performWindowDrag, method_getTypeEncoding(original));
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *press) {
            gPressedWindow = press.window;
            gPressedAt = press.locationInWindow;
            return press;
        }];
        return 1;
    }
    return 0;
}

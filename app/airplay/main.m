// Plays sound on an AirPlay speaker while the Mac's own output stays as it is. Volumutt starts it and ends it.
//
// In:  blocks of sound, and a request to show the speaker menu. See `header` in engine/src/airplay.rs.
// Out: a line of JSON twice a second. See `Status` there.
// It records nothing, saves nothing and opens no connections of its own. macOS sends the sound to the speaker.
//
//   volumutt-airplay --ahead SECONDS
//   volumutt-airplay --ahead SECONDS --silent   for tests: as if there were a speaker, but plays nothing
//   volumutt-airplay --check                    says whether the undocumented calls work here. No sound, no window
//   volumutt-airplay --picture FILE             draws the window into a file
#import <AVFoundation/AVFoundation.h>
#import <AVKit/AVKit.h>
#import <Cocoa/Cocoa.h>
#import <objc/message.h>
#import <objc/runtime.h>

static double gAhead = 1;
static BOOL gSilent;

#pragma mark The undocumented part

// Every undocumented call goes through here. It runs only if the method exists with exactly the types we expect, and an
// Objective-C exception counts as "doesn't work". A crash inside Apple's code ends this program, but not Volumutt.
static BOOL fits(id o, NSString *name, const char *types) {
    if (!o) return NO;
    Method m = class_getInstanceMethod(object_getClass(o), NSSelectorFromString(name));
    const char *t = m ? method_getTypeEncoding(m) : NULL;
    return t && strcmp(t, types) == 0;
}
static id ask(id o, NSString *name) {
    if (!fits(o, name, "@16@0:8")) return nil;
    @try {
        return ((id(*)(id, SEL))objc_msgSend)(o, NSSelectorFromString(name));
    } @catch (NSException *e) {
        return nil;
    }
}
static BOOL tell(id o, NSString *name, id value) {
    if (!fits(o, name, "v24@0:8@16")) return NO;
    @try {
        ((void (*)(id, SEL, id))objc_msgSend)(o, NSSelectorFromString(name), value);
        return YES;
    } @catch (NSException *e) {
        return NO;
    }
}
/// The chosen speakers, or nil for none. Without one, our sound would come out of the Mac.
static NSString *speakersOf(id context) {
    NSArray *all = ask(context, @"outputDevices");
    if (![all isKindOfClass:NSArray.class] || !all.count) return nil;
    NSMutableArray *names = [NSMutableArray new];
    for (id d in all) {
        NSString *n = ask(d, @"name");
        [names addObject:[n isKindOfClass:NSString.class] ? n : @"Speaker"];
    }
    return [names componentsJoinedByString:@", "];
}

#pragma mark Playing

/// One route of Volumutt: one app.
@interface Lane : NSObject
@property AVSampleBufferAudioRenderer *renderer;
@property int32_t rate;
/// Time of the next frame, in frames. Negative means: start again, a little ahead of the clock.
@property int64_t next;
@property double heard;
/// Too much is waiting, so new sound is dropped until it is back to normal.
@property BOOL dropping;
@end
@implementation Lane
@end

@interface Player : NSObject <NSApplicationDelegate, NSWindowDelegate>
@end
@implementation Player {
    AVSampleBufferRenderSynchronizer *_sync;
    AVSampleBufferAudioRenderer *_first;  // only for its destination, which all renderers here share
    AVRoutePickerView *_picker;
    id _context;
    NSString *_problem, *_speaker, *_shown;
    NSMutableDictionary<NSNumber *, Lane *> *_lanes;
    NSWindow *_window;
    NSTextField *_status;
    BOOL _running, _stalled;
    double _clock, _moved;  // the speaker's clock, and when it last moved
    long _gaps;
}

- (instancetype)init {
    self = [super init];
    _lanes = [NSMutableDictionary new];
    _sync = [AVSampleBufferRenderSynchronizer new];
    _first = [AVSampleBufferAudioRenderer new];
    _picker = [[AVRoutePickerView alloc] initWithFrame:NSMakeRect(0, 0, 44, 32)];
    _context = ask(_first, @"outputContext");
    NSString *key = ask(_context, @"ID");
    if (![key isKindOfClass:NSString.class] || ![ask(_context, @"outputDevices") isKindOfClass:NSArray.class] ||
        !tell(_picker, @"setOutputContextID:", key) || ![ask(_picker, @"outputContextID") isEqual:key])
        _problem = @"AirPlay for one app doesn't work with this version of macOS.";
    return self;
}
- (NSString *)problem { return _problem; }

static double seconds(CMTime t) {
    double s = CMTimeGetSeconds(t);
    return isfinite(s) && s > 0 ? s : 0;
}

- (NSString *)speakers { return gSilent ? @"Silent test" : _problem ? nil : speakersOf(_context); }

/// Notices at once when the speaker goes, so nothing comes out of the Mac.
- (void)lookForSpeaker {
    NSString *now = [self speakers];
    if (now == _speaker || [now isEqual:_speaker]) return;
    _speaker = now;
    _stalled = NO;
    [self stop];
    [self report];
}

- (void)stop {
    _running = NO;
    _sync.rate = 0;
    for (NSNumber *k in _lanes.allKeys) [self remove:k];
}

- (void)remove:(NSNumber *)key {
    AVSampleBufferAudioRenderer *r = _lanes[key].renderer;
    [NSNotificationCenter.defaultCenter removeObserver:self name:nil object:r];
    [r flush];
    [_sync removeRenderer:r atTime:kCMTimeInvalid completionHandler:nil];
    [_lanes removeObjectForKey:key];
}

- (Lane *)lane:(NSNumber *)key rate:(int32_t)rate {
    Lane *l = _lanes[key];
    if (l && l.rate == rate) return l;
    if (l) [self remove:key];
    l = [Lane new];
    l.rate = rate;
    l.next = -1;
    l.renderer = [AVSampleBufferAudioRenderer new];
    l.renderer.muted = gSilent;
    [_sync addRenderer:l.renderer];
    [NSNotificationCenter.defaultCenter addObserver:self
                                           selector:@selector(flushed:)
                                               name:AVSampleBufferAudioRendererWasFlushedAutomaticallyNotification
                                             object:l.renderer];
    _lanes[key] = l;
    return l;
}

/// macOS dropped what was waiting, because the speaker changed.
- (void)flushed:(NSNotification *)n {
    dispatch_async(dispatch_get_main_queue(), ^{
        for (Lane *l in self->_lanes.allValues)
            if (l.renderer == n.object) l.next = -1;
    });
}

/// Hands over `frames` stereo frames, or silence if `data` is nil.
- (void)hand:(NSData *)data frames:(int64_t)frames to:(Lane *)l {
    if (frames <= 0) return;
    AudioStreamBasicDescription f = {l.rate, kAudioFormatLinearPCM, kAudioFormatFlagsNativeFloatPacked, 8, 1, 8, 2, 32, 0};
    AudioChannelLayout stereo = {.mChannelLayoutTag = kAudioChannelLayoutTag_Stereo};
    CMAudioFormatDescriptionRef format = NULL;
    CMBlockBufferRef block = NULL;
    CMSampleBufferRef sample = NULL;
    size_t size = (size_t)frames * 8;
    CMAudioFormatDescriptionCreate(NULL, &f, sizeof stereo, &stereo, 0, NULL, NULL, &format);
    OSStatus e = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, size, NULL, NULL, 0, size, kCMBlockBufferAssureMemoryNowFlag, &block);
    if (!e) e = data ? CMBlockBufferReplaceDataBytes(data.bytes, block, 0, size) : CMBlockBufferFillDataBytes(0, block, 0, size);
    if (!e && format)
        e = CMAudioSampleBufferCreateReadyWithPacketDescriptions(NULL, block, format, frames, CMTimeMake(l.next, l.rate), NULL, &sample);
    if (!e && sample) {
        [l.renderer enqueueSampleBuffer:sample];
        l.next += frames;
    }
    if (sample) CFRelease(sample);
    if (block) CFRelease(block);
    if (format) CFRelease(format);
}

- (void)play:(NSData *)data lane:(NSNumber *)key rate:(int32_t)rate {
    [self lookForSpeaker];
    if (!_speaker || _stalled || rate < 8000) return;
    Lane *l = [self lane:key rate:rate];
    l.heard = CACurrentMediaTime();
    CMTime clock = CMTimeMaximum(_sync.currentTime, kCMTimeZero);
    double now = seconds(clock), waiting = (double)l.next / rate - now;
    if (l.next >= 0 && waiting < 0.02) {
        _gaps++;
        l.next = -1;
    }
    if (l.next < 0) {
        // Begin with silence. The sound after it then always has this much time to reach the speaker.
        l.next = (int64_t)((now + 0.01) * rate);
        [self hand:nil frames:(int64_t)(gAhead * rate) to:l];
        waiting = gAhead;
        l.dropping = NO;
    }
    // While a speaker connects, its clock stands still and sound piles up. That would stay as an extra delay.
    if (waiting > gAhead + 0.5) l.dropping = YES;
    if (waiting <= gAhead) l.dropping = NO;
    if (!l.dropping) [self hand:data frames:(int64_t)(data.length / 8) to:l];
    if (!_running) {
        _running = YES;
        _moved = CACurrentMediaTime();
        // Carry on where the clock stopped. Set back to 0, it gives the old time for a moment.
        [_sync setRate:1 time:clock];
    }
}

#pragma mark Reports

- (void)look {
    [self lookForSpeaker];
    double now = CACurrentMediaTime(), clock = seconds(_sync.currentTime);
    if (clock != _clock) _moved = now;
    _clock = clock;
    BOOL failed = NO;
    for (NSNumber *k in _lanes.allKeys) {
        Lane *l = _lanes[k];
        failed |= l.renderer.status == AVQueuedSampleBufferRenderingStatusFailed;
        // What was sent plays on before its lane goes.
        if (now - l.heard > 2 && (double)l.next / l.rate < clock) [self remove:k];
    }
    if (!_lanes.count && _running && now - _moved < 1) [self stop];
    // A speaker that is chosen but doesn't play. The app gets a normal output back.
    if (failed || (_running && now - _moved > 6)) {
        _stalled = YES;
        [self stop];
    }
    [self report];
}

- (void)report {
    NSMutableArray *waiting = [NSMutableArray new];
    for (NSNumber *k in _lanes) [waiting addObject:@[k, @((double)_lanes[k].next / _lanes[k].rate - seconds(_sync.currentTime))]];
    NSDictionary *d = @{
        @"speaker": _speaker ?: NSNull.null,
        @"ok": @((BOOL)(_speaker && !_stalled)),  // without the cast, JSON gets 1 and not true
        @"window": @(_window.isVisible),
        @"problem": _problem ?: NSNull.null,
        @"waiting": waiting,
        @"gaps": @(_gaps),
    };
    NSData *j = [NSJSONSerialization dataWithJSONObject:d options:0 error:nil];
    fwrite(j.bytes, 1, j.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
    NSString *s = _problem ?: _stalled ? [NSString stringWithFormat:@"%@ doesn't answer. Choose it again, or another one.", _speaker]
                  : _speaker ? [NSString stringWithFormat:@"Playing on %@. You can close this window.", _speaker]
                             : @"No speaker chosen yet.";
    if (![s isEqual:_shown]) _status.stringValue = s;
    _shown = s;
}

#pragma mark The window

- (void)build {
    _window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 400, 206)
                                          styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable
                                            backing:NSBackingStoreBuffered
                                              defer:NO];
    _window.title = @"AirPlay speaker";
    _window.delegate = self;
    _window.releasedWhenClosed = NO;
    _window.level = NSFloatingWindowLevel;
    NSView *v = _window.contentView;
    NSTextField *help = [NSTextField wrappingLabelWithString:
        @"Click the AirPlay button and choose a speaker. Sound is heard about a second later there, so videos won't match. "
        @"It goes over your network, straight to the speaker you choose."];
    help.frame = NSMakeRect(20, 108, 360, 80);
    [v addSubview:help];
    _picker.frame = NSMakeRect(20, 62, 48, 36);
    _picker.accessibilityLabel = @"Choose an AirPlay speaker";
    [v addSubview:_picker];
    _status = [NSTextField wrappingLabelWithString:@""];
    _status.frame = NSMakeRect(80, 58, 300, 40);
    [v addSubview:_status];
    NSButton *done = [NSButton buttonWithTitle:@"Done" target:_window action:@selector(performClose:)];
    done.keyEquivalent = @"\r";
    done.frame = NSMakeRect(300, 14, 84, 32);
    [v addSubview:done];
    _shown = nil;
}

- (void)show {
    if (!_window) {
        [self build];
        [_window center];
    }
    _stalled = NO;
    [_window makeKeyAndOrderFront:nil];
    [NSApp activate];
    [self report];
}

- (void)windowWillClose:(NSNotification *)n {
    dispatch_async(dispatch_get_main_queue(), ^{ [self report]; });
}

- (int)picture:(NSString *)path {
    [self build];
    _window.appearance = [NSAppearance appearanceNamed:NSAppearanceNameAqua];
    [self report];
    NSView *v = _window.contentView;
    NSBitmapImageRep *b = [v bitmapImageRepForCachingDisplayInRect:v.bounds];
    [v cacheDisplayInRect:v.bounds toBitmapImageRep:b];
    return [[b representationUsingType:NSBitmapImageFileTypePNG properties:@{}] writeToFile:path atomically:YES] ? 0 : 1;
}

- (void)applicationDidFinishLaunching:(NSNotification *)n {
    NSTimer *t = [NSTimer timerWithTimeInterval:0.5 target:self selector:@selector(look) userInfo:nil repeats:YES];
    NSTimer *quick = [NSTimer timerWithTimeInterval:0.05 target:self selector:@selector(lookForSpeaker) userInfo:nil repeats:YES];
    // Also while the speaker menu is open.
    [NSRunLoop.mainRunLoop addTimer:t forMode:NSRunLoopCommonModes];
    [NSRunLoop.mainRunLoop addTimer:quick forMode:NSRunLoopCommonModes];
    [NSThread detachNewThreadWithBlock:^{ [self listen]; }];
    [self look];
}

/// Reads what Volumutt sends. When that ends, so do we.
- (void)listen {
    uint32_t h[4];
    while (fread(h, sizeof h, 1, stdin) == 1) {
        if (h[0] == 2) {
            dispatch_async(dispatch_get_main_queue(), ^{ [self show]; });
            continue;
        }
        if (h[0] != 1 || h[3] > 1 << 20) break;
        NSMutableData *d = [NSMutableData dataWithLength:(NSUInteger)h[3] * 8];
        if (h[3] && fread(d.mutableBytes, d.length, 1, stdin) != 1) break;
        NSNumber *lane = @(h[1]);
        int32_t rate = (int32_t)h[2];
        dispatch_async(dispatch_get_main_queue(), ^{ [self play:d lane:lane rate:rate]; });
    }
    exit(0);
}
@end

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        NSString *picture;
        BOOL check = NO;
        for (int i = 1; i < argc; i++) {
            NSString *a = @(argv[i]);
            if ([a isEqual:@"--silent"]) gSilent = YES;
            if ([a isEqual:@"--check"]) check = YES;
            if ([a isEqual:@"--ahead"] && i + 1 < argc) gAhead = MIN(MAX(atof(argv[++i]), 0.1), 5);
            if ([a isEqual:@"--picture"] && i + 1 < argc) picture = @(argv[++i]);
        }
        NSApplication *app = NSApplication.sharedApplication;
        static Player *player;
        player = [Player new];
        if (check) {
            puts(player.problem ? player.problem.UTF8String : "ok");
            return player.problem ? 1 : 0;
        }
        if (picture) return [player picture:picture];
        app.delegate = player;
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [app run];
    }
    return 0;
}

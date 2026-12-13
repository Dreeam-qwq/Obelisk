// No device discovery, TCC requests or AVFoundation inputs in the lab executable.
#import "CameraInput.h"
#import <AppKit/AppKit.h>
#import <libproc.h>
#import <assert.h>

static CVPixelBufferRef pattern(size_t w, size_t h, uint8_t tick)
{
    NSDictionary *attributes = @{(NSString *)kCVPixelBufferBytesPerRowAlignmentKey: @256};
    CVPixelBufferRef image;
    assert(CVPixelBufferCreate(NULL, w, h, kCVPixelFormatType_32BGRA,
        (__bridge CFDictionaryRef)attributes, &image) == kCVReturnSuccess);
    assert(!CVPixelBufferLockBaseAddress(image, 0));
    size_t stride = CVPixelBufferGetBytesPerRow(image);
    assert(stride > w * 4);
    for (size_t y = 0; y < h; y++) {
        uint8_t *row = (uint8_t *)CVPixelBufferGetBaseAddress(image) + y * stride;
        for (size_t x = 0; x < w; x++) {
            row[4*x] = tick;
            row[4*x+1] = x < w/2 ? 17 : 83;
            row[4*x+2] = y < h/2 ? 167 : 53;
            row[4*x+3] = 255;
        }
    }
    CVPixelBufferUnlockBaseAddress(image, 0);
    return image;
}

static void checkConversion(void)
{
    uint8_t *bgr = malloc(OBFrameBytes), *scratch = malloc(OBWidth * OBHeight * 4);
    CVPixelBufferRef image = pattern(321, 321, 77);
    assert(OBConvertCameraFrame(image, bgr, scratch));
    assert(!memcmp(bgr, (uint8_t[]){0,0,0}, 3));
    assert(!memcmp(bgr + 3*80, (uint8_t[]){77,17,53}, 3));
    assert(!memcmp(bgr + 3*(OBWidth*479+559), (uint8_t[]){77,83,167}, 3));
    assert(!memcmp(bgr + OBFrameBytes-3, (uint8_t[]){0,0,0}, 3));
    CVPixelBufferRelease(image);
    image = pattern(322, 161, 90);
    assert(OBConvertCameraFrame(image, bgr, scratch));
    assert(!memcmp(bgr, (uint8_t[]){0,0,0}, 3));
    assert(!memcmp(bgr + 3*(OBWidth*80), (uint8_t[]){90,17,53}, 3));
    assert(!memcmp(bgr + OBFrameBytes-3, (uint8_t[]){0,0,0}, 3));
    CVPixelBufferRelease(image);
    free(bgr);
    free(scratch);
}

@interface FakeInput : NSObject <OBCameraSource>
@property(nonatomic, copy) NSString *mode;
@property(atomic) int starts, stops, frames;
@end

@implementation FakeInput
- (OBCameraState)availability
{
    if ([_mode isEqual:@"denied"]) return OBCameraDenied;
    if ([_mode isEqual:@"busy"]) return OBCameraBusy;
    if ([_mode isEqual:@"restricted"]) return OBCameraRestricted;
    if ([_mode isEqual:@"unplug"] && self.frames) return OBCameraMissing;
    return OBCameraWaiting;
}
- (OBCameraState)start
{
    assert(self.starts == self.stops);
    self.starts++;
    return OBCameraCapturing;
}
- (CVPixelBufferRef)copyFrameUntil:(uint64_t)deadline
{
    if ([_mode isEqual:@"timeout"]) {
        usleep(10000);
        return NULL;
    }
    self.frames++;
    if (self.frames == 2 && [_mode isEqual:@"crash"]) {
        puts("streaming");
        fflush(stdout);
    }
    return pattern(324, 243, self.frames);
}
- (void)stop
{
    assert(self.starts == self.stops + 1);
    self.stops++;
}
@end

static OBCameraProcess identity(pid_t pid)
{
    struct proc_bsdinfo info;
    assert(proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, sizeof(info)) == sizeof(info));
    return (OBCameraProcess){pid, info.pbi_uid, info.pbi_start_tvsec, info.pbi_start_tvusec};
}

int main(int argc, char **argv)
{
    @autoreleasepool {
        checkConversion();
        if (argc == 1) return 0;
        assert(argc == 4);
        FakeInput *source = [FakeInput new];
        source.mode = @(argv[3]);
        OBCameraProcess supervisor = identity(getppid()), game = identity(atoi(argv[1]));
        NSString *engine = @(argv[2]);
        OBCameraSession *lease = [[OBCameraSession alloc] initWithSource:source];
        NSString *dir = lease.directory;
        assert(lease && !source.starts);
        if ([source.mode isEqual:@"cancel"]) {
            [lease stop];
            assert(![lease activateWithSupervisor:supervisor game:game engine:engine]);
            assert(access(dir.fileSystemRepresentation, F_OK) < 0);
            return 0;
        }
        if ([source.mode isEqual:@"wrong-birth"]) {
            game.microseconds++;
            assert(![lease activateWithSupervisor:supervisor game:game engine:engine]);
            assert(access(dir.fileSystemRepresentation, F_OK) < 0);
            return 0;
        }
        assert([lease activateWithSupervisor:supervisor game:game engine:engine]);
        assert(!source.starts && lease.state == OBCameraWaiting);
        // Private pipe to the runner only. Never put the endpoint in test logs.
        puts(dir.fileSystemRepresentation);
        fflush(stdout);
        for (int i = 0; i < 4500 && !access(dir.fileSystemRepresentation, F_OK); ++i) {
            if (source.frames && !source.stops) {
                if ([source.mode isEqual:@"stop"]) [lease stop];
                if ([source.mode isEqual:@"detach"]) lease = nil;
                if ([source.mode isEqual:@"sleep"])
                    [NSWorkspace.sharedWorkspace.notificationCenter postNotificationName:NSWorkspaceWillSleepNotification object:nil];
                if ([source.mode isEqual:@"quit"])
                    [NSNotificationCenter.defaultCenter postNotificationName:NSApplicationWillTerminateNotification object:nil];
            }
            usleep(10000);
        }
        assert(access(dir.fileSystemRepresentation, F_OK) < 0);
        assert(source.starts == source.stops);
        if ([source.mode isEqual:@"normal"]) assert(source.starts == 10 && source.frames >= 100);
        if ([source.mode isEqual:@"crash"]) assert(source.frames >= 2 && source.starts == 1);
        if ([source.mode isEqual:@"unplug"]) assert(lease.state == OBCameraMissing);
        if ([source.mode isEqual:@"timeout"]) assert(lease.state == OBCameraTimedOut);
        if ([source.mode isEqual:@"denied"]) assert(!source.starts && lease.state == OBCameraDenied);
        if ([source.mode isEqual:@"busy"]) assert(!source.starts && lease.state == OBCameraBusy);
        if ([source.mode isEqual:@"restricted"]) assert(!source.starts && lease.state == OBCameraRestricted);
        if ([source.mode isEqual:@"stop"] || [source.mode isEqual:@"sleep"] ||
            [source.mode isEqual:@"quit"] || [source.mode isEqual:@"crash"]) assert(lease.state == OBCameraOff);
        if (lease) assert(![lease activateWithSupervisor:supervisor game:game engine:engine]);
        printf("starts=%d stops=%d frames=%d\n", source.starts, source.stops, source.frames);
    }
    return 0;
}

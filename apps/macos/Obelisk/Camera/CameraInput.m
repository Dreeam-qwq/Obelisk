#import "CameraInput.h"
#import <AVFoundation/AVFoundation.h>
#import <Accelerate/Accelerate.h>

// The connection applies device rotation and disables mirroring. Scale BGRA with
// the actual source stride, then pack bottom-up BGR without cropping the image.
BOOL OBConvertCameraFrame(CVPixelBufferRef image, uint8_t *destination, uint8_t *scratch)
{
    if (!image || CVPixelBufferGetPixelFormatType(image) != kCVPixelFormatType_32BGRA ||
        CVPixelBufferLockBaseAddress(image, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return NO;

    vImage_Buffer src = {CVPixelBufferGetBaseAddress(image), CVPixelBufferGetHeight(image),
                         CVPixelBufferGetWidth(image), CVPixelBufferGetBytesPerRow(image)};
    BOOL ok = NO;
    if (src.data && src.width && src.height && src.width <= 16384 && src.height <= 16384 &&
        src.rowBytes >= 4 * src.width) {
        double scale = MIN((double)OBWidth / src.width, (double)OBHeight / src.height);
        size_t w = MAX(1, lround(scale * src.width)), h = MAX(1, lround(scale * src.height));
        size_t x = (OBWidth - w) / 2, y = (OBHeight - h) / 2;
        vImage_Buffer dst = {scratch, h, w, 4 * w};
        if (src.width == w && src.height == h) dst = src;
        if (dst.data == src.data || vImageScale_ARGB8888(&src, &dst, NULL, kvImageNoFlags) == kvImageNoError) {
            if (w != OBWidth || h != OBHeight) memset(destination, 0, OBFrameBytes);
            for (size_t row = 0; row < h; ++row) {
                const uint8_t *p = (uint8_t *)dst.data + row * dst.rowBytes;
                uint8_t *out = destination + 3 * ((OBHeight - 1 - y - row) * OBWidth + x);
                for (size_t i = 0; i < w; ++i) memcpy(out + 3*i, p + 4*i, 3);
            }
            ok = YES;
        }
    }
    CVPixelBufferUnlockBaseAddress(image, kCVPixelBufferLock_ReadOnly);
    return ok;
}

static OBCameraState permission(void)
{
    switch ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo]) {
        case AVAuthorizationStatusAuthorized: return OBCameraWaiting;
        case AVAuthorizationStatusRestricted: return OBCameraRestricted;
        default: return OBCameraDenied;
    }
}

@implementation OBCameraSession (Authorization)
+ (void)requestVideoAccess:(void (^)(OBCameraState))completion
{
    void (^finish)(void) = ^{
        dispatch_async(dispatch_get_main_queue(), ^{ completion(permission()); });
    };
    if ([AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo] == AVAuthorizationStatusNotDetermined)
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(BOOL granted) { finish(); }];
    else finish();
}
@end

@interface OBVideoSource () <AVCaptureVideoDataOutputSampleBufferDelegate>
@end

@implementation OBVideoSource {
    NSString *_deviceID;
    AVCaptureSession *_session;
    AVCaptureVideoDataOutput *_output;
    dispatch_queue_t _frames;
    dispatch_semaphore_t _ready;
    CVPixelBufferRef _latest;
    BOOL _interrupted;
}

- (instancetype)initWithID:(NSString *)deviceID
{
    if ((self = [super init])) {
        _deviceID = [deviceID copy];
        _frames = dispatch_queue_create("obelisk.camera.frames", DISPATCH_QUEUE_SERIAL);
    }
    return self;
}

- (AVCaptureDevice *)device
{
    AVCaptureDevice *d = [AVCaptureDevice deviceWithUniqueID:_deviceID];
    return [d.uniqueID isEqual:_deviceID] && d.connected && [d hasMediaType:AVMediaTypeVideo] ? d : nil;
}

- (OBCameraState)availability
{
    OBCameraState access = permission();
    if (access != OBCameraWaiting) return access;
    if (_session) {
        @synchronized (self) {
            if (_interrupted) return OBCameraFailed;
        }
        return _session.running ? OBCameraWaiting : OBCameraFailed;
    }
    AVCaptureDevice *device = self.device;
    if (!device) return OBCameraMissing;
    if (device.inUseByAnotherApplication) return OBCameraBusy;
    return OBCameraWaiting;
}

- (void)interrupted:(NSNotification *)note
{
    @synchronized (self) {
        if (!note.object || (note.object != _session && ![note.object isKindOfClass:AVCaptureDevice.class])) return;
        _interrupted = YES;
        if (_ready) dispatch_semaphore_signal(_ready);
    }
}

- (OBCameraState)start
{
    OBCameraState available = self.availability;
    if (available != OBCameraWaiting) return available;
    AVCaptureDevice *device = self.device;
    if (!device) return OBCameraMissing;
    AVCaptureDeviceInput *input = [AVCaptureDeviceInput deviceInputWithDevice:device error:NULL];
    if (!input) return OBCameraBusy;
    _session = [[AVCaptureSession alloc] init];
    _output = [[AVCaptureVideoDataOutput alloc] init];
    _output.alwaysDiscardsLateVideoFrames = YES;
    _output.videoSettings = @{(NSString *)kCVPixelBufferPixelFormatTypeKey: @(kCVPixelFormatType_32BGRA)};
    if (![_session canAddInput:input]) return OBCameraFailed;
    [_session addInput:input];
    if ([_session canSetSessionPreset:AVCaptureSessionPreset640x480])
        _session.sessionPreset = AVCaptureSessionPreset640x480;
    if (![_session canAddOutput:_output]) return OBCameraFailed;
    [_session addOutput:_output];
    AVCaptureConnection *link = [_output connectionWithMediaType:AVMediaTypeVideo];
    if (!link) return OBCameraFailed;
    if (link.isVideoMirroringSupported) {
        link.automaticallyAdjustsVideoMirroring = NO;
        link.videoMirrored = NO;
    }
    AVCaptureDeviceRotationCoordinator *rotation =
        [[AVCaptureDeviceRotationCoordinator alloc] initWithDevice:device previewLayer:nil];
    CGFloat angle = rotation.videoRotationAngleForHorizonLevelCapture;
    if ([link isVideoRotationAngleSupported:angle]) link.videoRotationAngle = angle;
    else if (angle != link.videoRotationAngle) return OBCameraFailed;

    _ready = dispatch_semaphore_create(0);
    _interrupted = NO;
    NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
    for (NSString *name in @[AVCaptureSessionRuntimeErrorNotification, AVCaptureSessionWasInterruptedNotification])
        [center addObserver:self selector:@selector(interrupted:) name:name object:_session];
    [center addObserver:self selector:@selector(interrupted:) name:AVCaptureDeviceWasDisconnectedNotification object:device];
    [_output setSampleBufferDelegate:self queue:_frames];
    [_session startRunning];
    return _session.running ? OBCameraCapturing : OBCameraFailed;
}

- (void)captureOutput:(AVCaptureOutput *)output didOutputSampleBuffer:(CMSampleBufferRef)sample
       fromConnection:(AVCaptureConnection *)link
{
    CVPixelBufferRef buffer = CMSampleBufferGetImageBuffer(sample);
    if (!buffer) return;
    @synchronized (self) {
        if (_interrupted) return;
        if (_latest) CVPixelBufferRelease(_latest);
        else dispatch_semaphore_signal(_ready);
        _latest = CVPixelBufferRetain(buffer);
    }
}

- (CVPixelBufferRef)copyFrameUntil:(uint64_t)deadline
{
    uint64_t now = clock_gettime_nsec_np(CLOCK_MONOTONIC);
    if (deadline <= now || dispatch_semaphore_wait(_ready, dispatch_time(DISPATCH_TIME_NOW, deadline - now)))
        return NULL;
    @synchronized (self) {
        if (_interrupted) return NULL;
        CVPixelBufferRef image = _latest;
        _latest = NULL;
        return image;
    }
}

- (void)stop
{
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [_output setSampleBufferDelegate:nil queue:NULL];
    [_session stopRunning];
    dispatch_sync(_frames, ^{});
    @synchronized (self) {
        if (_latest) CVPixelBufferRelease(_latest);
        _latest = NULL;
        _output = nil;
        _session = nil;
        _ready = nil;
    }
}
@end

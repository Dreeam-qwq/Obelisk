#import "OBCameraSession.h"
#import <CoreVideo/CoreVideo.h>

enum { OBWidth = 640, OBHeight = 480, OBFrameBytes = OBWidth * OBHeight * 3 };

// The source is accessed on the session worker, not the application main thread.
// Ownership of one retained, top-down, unmirrored BGRA buffer passes to the caller.
@protocol OBCameraSource <NSObject>
- (OBCameraState)availability;
- (OBCameraState)start;
- (CVPixelBufferRef)copyFrameUntil:(uint64_t)deadline CF_RETURNS_RETAINED;
- (void)stop;
@end

@interface OBVideoSource : NSObject <OBCameraSource>
- (instancetype)initWithID:(NSString *)deviceID;
@end

@interface OBCameraSession (Source)
- (instancetype)initWithSource:(id<OBCameraSource>)source;
@end

BOOL OBConvertCameraFrame(CVPixelBufferRef image, uint8_t *destination, uint8_t *scratch);

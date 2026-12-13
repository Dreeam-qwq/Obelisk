#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

// Mirrors supervisor::Identity. Only use the live, admitted game and supervisor,
// never a PID read from a profile or recovered from an old session.
typedef struct {
    pid_t pid;
    uid_t uid;
    uint64_t seconds, microseconds;
} OBCameraProcess;

typedef NS_ENUM(NSInteger, OBCameraState) {
    OBCameraOff, OBCameraWaiting, OBCameraCapturing, OBCameraDenied, OBCameraRestricted,
    OBCameraMissing, OBCameraBusy, OBCameraFailed, OBCameraTimedOut
};

@interface OBCameraSession : NSObject
// One lease per launch. Mount directory read-only at /run/obelisk-camera,
// then activate once the supervisor has admitted its game. No pre-launch socket.
- (nullable instancetype)initWithDeviceID:(NSString *)deviceID;
- (instancetype)init NS_UNAVAILABLE;
@property(nonatomic, readonly, copy) NSString *directory;
@property(nonatomic, readonly) OBCameraState state;
- (BOOL)activateWithSupervisor:(OBCameraProcess)supervisor
                         game:(OBCameraProcess)game
                       engine:(NSString *)engine;
// Terminal, including before activation. Drop the lease on detach, revoke or cancel.
- (void)stop;
@end

@interface OBCameraSession (Authorization)
// Only from an explicit user action. No microphone request.
+ (void)requestVideoAccess:(void (^)(OBCameraState))completion;
@end

NS_ASSUME_NONNULL_END

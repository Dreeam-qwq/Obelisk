#import "CameraInput.h"
#import <AppKit/AppKit.h>
#import <Security/Security.h>
#import <libproc.h>
#import <poll.h>
#import <sys/socket.h>
#import <sys/proc.h>
#import <sys/un.h>
#import <unistd.h>

static uint64_t now(void) { return clock_gettime_nsec_np(CLOCK_MONOTONIC); }

static BOOL alive(OBCameraProcess process, pid_t parent)
{
    struct proc_bsdinfo info;
    return process.pid > 1 && process.uid == getuid() &&
        proc_pidinfo(process.pid, PROC_PIDTBSDINFO, 0, &info, sizeof(info)) == sizeof(info) &&
        info.pbi_status != SZOMB && (!parent || info.pbi_ppid == (uint32_t)parent) &&
        info.pbi_uid == process.uid && info.pbi_start_tvsec == process.seconds &&
        info.pbi_start_tvusec == process.microseconds;
}

// Wine can reparent a Windows child to launchd. Only the admitted game
// leads this process group inside its supervisor's private setsid() session.
static BOOL belongsToGame(pid_t peer, pid_t leader, pid_t supervisor)
{
    pid_t pid = peer;
    for (int i = 0; i < 64 && pid > 1; i++) {
        struct proc_bsdinfo info;
        if (proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, sizeof(info)) != sizeof(info) ||
            info.pbi_uid != getuid() || info.pbi_status == SZOMB) return NO;
        if (info.pbi_ppid == (uint32_t)leader) return YES;
        if (info.pbi_ppid == 1)
            return getpgid(leader) == leader && getpgid(peer) == leader &&
                   getsid(supervisor) == supervisor && getsid(leader) == supervisor &&
                   getsid(peer) == supervisor;
        pid = info.pbi_ppid;
    }
    return NO;
}

// The runtime may be locally signed. Pin its exact CodeDirectory, not a
// certificate name. Release provenance is checked by Voile, not by this lease.
static NSData *codeHash(SecStaticCodeRef code)
{
    CFDictionaryRef info = NULL;
    if (SecCodeCopySigningInformation(code, kSecCSDefaultFlags, &info)) return nil;
    return CFBridgingRelease(info)[(__bridge NSString *)kSecCodeInfoUnique];
}

static NSData *engineHash(NSString *engine)
{
    SecStaticCodeRef code = NULL;
    if (SecStaticCodeCreateWithPath((__bridge CFURLRef)[NSURL fileURLWithPath:engine], 0, &code)) return nil;
    NSData *digest = SecStaticCodeCheckValidity(code, 0, NULL) ? nil : codeHash(code);
    CFRelease(code);
    return digest;
}

static BOOL allowed(int fd, pid_t leader, pid_t supervisor, const char *engine, NSData *expected)
{
    audit_token_t token;
    socklen_t length = sizeof(token);
    char path[PROC_PIDPATHINFO_MAXSIZE];
    uid_t uid;
    gid_t gid;
    pid_t pid;
    if (getpeereid(fd, &uid, &gid) || uid != getuid() ||
        getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &length) || length != sizeof(token)) return NO;
    length = sizeof(pid);
    if (getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &length) || length != sizeof(pid) ||
        !belongsToGame(pid, leader, supervisor) || proc_pidpath_audittoken(&token, path, sizeof(path)) <= 0 ||
        strcmp(path, engine)) return NO;
    if (!expected) return YES; // Already checked this connection's signature at accept.
    NSDictionary *attributes = @{(__bridge NSString *)kSecGuestAttributeAudit:
        [NSData dataWithBytes:&token length:sizeof(token)]};
    SecCodeRef code = NULL;
    if (SecCodeCopyGuestWithAttributes(NULL, (__bridge CFDictionaryRef)attributes, 0, &code)) return NO;
    BOOL ok = !SecCodeCheckValidity(code, 0, NULL) && [expected isEqual:codeHash((SecStaticCodeRef)code)];
    CFRelease(code);
    return ok;
}

static int request(int fd)
{
    uint8_t req[8];
    if (recv(fd, req, sizeof(req), MSG_WAITALL) != sizeof(req) ||
        memcmp(req, "OCAM\1", 5) || req[6] || req[7]) return 0;
    return req[5];
}

static BOOL header(int fd, uint8_t op, uint32_t length)
{
    uint8_t bytes[12] = {'O','C','A','M',1,op,0,0};
    length = CFSwapInt32HostToLittle(length);
    memcpy(bytes + 8, &length, sizeof(length));
    return send(fd, bytes, sizeof(bytes), 0) == sizeof(bytes);
}

// The worker retains the run, not the public lease. Losing the app's lease
// cancels the run even while the game still owns its installation.
@interface OBCameraRun : NSObject
@property(nonatomic, strong) id<OBCameraSource> source;
@property(nonatomic, copy) NSString *directory;
@property(nonatomic, copy) NSString *engine;
@property(nonatomic) OBCameraProcess supervisor, game;
@property(atomic) BOOL cancelled;
@property(atomic) OBCameraState state;
- (void)serve:(int)listener;
@end

@implementation OBCameraRun
- (BOOL)valid
{
    return !self.cancelled && alive(_supervisor, 0) && alive(_game, _supervisor.pid);
}

- (BOOL)deliver:(int)stream pixels:(uint8_t *)pixels scratch:(uint8_t *)scratch
{
    uint64_t deadline = now() + 2500 * NSEC_PER_MSEC;
    if (self.state != OBCameraCapturing) {
        OBCameraState result = [_source start];
        self.state = result;
        if (result != OBCameraCapturing) return NO;
    }
    CVPixelBufferRef image = NULL;
    while (!image && now() < deadline && self.valid) {
        struct pollfd peer = {stream, POLLIN, 0};
        if (poll(&peer, 1, 0) != 0) return NO; // peer left or pipelined requests
        OBCameraState status = [_source availability];
        if (status != OBCameraWaiting) {
            self.state = status;
            return NO;
        }
        image = [_source copyFrameUntil:MIN(deadline, now() + 50 * NSEC_PER_MSEC)];
    }
    if (!image) {
        self.state = OBCameraTimedOut;
        return NO;
    }
    BOOL converted = OBConvertCameraFrame(image, pixels, scratch);
    CVPixelBufferRelease(image);
    if (!converted) {
        self.state = OBCameraFailed;
        return NO;
    }
    if (!self.valid || !allowed(stream, _game.pid, _supervisor.pid, _engine.fileSystemRepresentation, nil) ||
        now() >= deadline || !header(stream, 'F', OBFrameBytes)) return NO;
    for (size_t sent = 0; sent < OBFrameBytes;) {
        if (!self.valid || now() >= deadline) return NO;
        ssize_t count = send(stream, pixels + sent, OBFrameBytes - sent, 0);
        if (count <= 0) return NO;
        sent += count;
    }
    return YES;
}

- (void)serve:(int)listener
{
    // Only the first authenticated F request acquires the device, never Q or S.
    static dispatch_once_t once;
    static dispatch_semaphore_t exclusive;
    dispatch_once(&once, ^{ exclusive = dispatch_semaphore_create(1); });
    int stream = -1;
    BOOL held = NO;
    uint64_t idle = 0, next = 0;
    uint8_t *pixels = malloc(OBFrameBytes), *scratch = malloc(OBWidth * OBHeight * 4);
    NSData *digest = engineHash(_engine);
    if (!pixels || !scratch || !digest) self.state = OBCameraFailed;
    while (pixels && scratch && digest && self.valid) @autoreleasepool {
        struct pollfd fds[] = {{listener, POLLIN, 0}, {stream, POLLIN, 0}};
        int n = poll(fds, 2, 40);
        if (n < 0 && errno == EINTR) continue;
        if (n < 0 || !self.valid) break;
        if (stream >= 0 && (fds[1].revents || now() >= idle)) {
            if (now() < idle && fds[1].revents && request(stream) == 'F' &&
                allowed(stream, _game.pid, _supervisor.pid, _engine.fileSystemRepresentation, nil) && self.valid) {
                if (!held) held = !dispatch_semaphore_wait(exclusive, DISPATCH_TIME_NOW);
                if (!held) self.state = OBCameraBusy;
                else {
                    uint64_t t = now();
                    if (next > t) usleep((useconds_t)((next - t) / 1000));
                    next = now() + NSEC_PER_SEC / 30;
                    if (self.valid && [self deliver:stream pixels:pixels scratch:scratch]) {
                        idle = now() + 350 * NSEC_PER_MSEC;
                        continue;
                    }
                }
            }
            close(stream);
            stream = -1;
            if (held) {
                [_source stop];
                dispatch_semaphore_signal(exclusive);
                held = NO;
            }
            if (self.state != OBCameraCapturing && self.state != OBCameraWaiting) break;
            self.state = OBCameraWaiting;
        }
        if (!(fds[0].revents & POLLIN)) continue;
        int fd = accept(listener, NULL, NULL);
        if (fd < 0) continue;
        int yes = 1;
        struct timeval timeout = {.tv_usec = 150000};
        if (allowed(fd, _game.pid, _supervisor.pid, _engine.fileSystemRepresentation, digest) &&
            !setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &yes, sizeof(yes)) &&
            !setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout)) &&
            !setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout))) {
            int op = request(fd);
            if (self.valid && (op == 'Q' || op == 'S')) {
                OBCameraState status = [_source availability];
                if (status != OBCameraWaiting) {
                    self.state = status;
                    close(fd);
                    break;
                }
                if (op == 'Q') header(fd, 'Q', 0);
                else if (stream < 0 && header(fd, 'S', 0)) {
                    stream = fd;
                    idle = now() + 350 * NSEC_PER_MSEC;
                    continue;
                }
            }
        }
        close(fd);
    }
    if (held) {
        [_source stop];
        dispatch_semaphore_signal(exclusive);
    }
    if (stream >= 0) close(stream);
    close(listener);
    free(scratch);
    free(pixels);
    unlink([_directory stringByAppendingPathComponent:@"v1.sock"].fileSystemRepresentation);
    rmdir(_directory.fileSystemRepresentation);
    if (self.cancelled || self.state == OBCameraCapturing || self.state == OBCameraWaiting)
        self.state = OBCameraOff;
}
@end

@implementation OBCameraSession {
    OBCameraRun *_run;
    BOOL _activated;
}

- (instancetype)initWithDeviceID:(NSString *)deviceID
{
    if (!deviceID.length) return nil;
    return [self initWithSource:[[OBVideoSource alloc] initWithID:deviceID]];
}

- (instancetype)initWithSource:(id<OBCameraSource>)source
{
    if ((self = [super init])) {
        char path[] = "/private/tmp/obelisk-camera-XXXXXXXX";
        if (!mkdtemp(path)) return nil;
        _run = [[OBCameraRun alloc] init];
        _run.directory = @(path);
        _run.source = source;
        [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(end:)
            name:NSWorkspaceWillSleepNotification object:nil];
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(end:)
            name:NSApplicationWillTerminateNotification object:nil];
    }
    return self;
}

- (NSString *)directory { return _run.directory; }
- (OBCameraState)state { return _run.state; }

- (BOOL)activateWithSupervisor:(OBCameraProcess)supervisor game:(OBCameraProcess)game engine:(NSString *)engine
{
    @synchronized (self) {
        if (_activated || _run.cancelled) return NO;
        _run.game = game;
        _run.supervisor = supervisor;
        // NSString may shorten /private/tmp to /tmp, unlike proc_pidpath_audittoken.
        char canonical[PATH_MAX];
        if (!engine.isAbsolutePath || !realpath(engine.fileSystemRepresentation, canonical)) {
            [self stop];
            _run.state = OBCameraFailed;
            return NO;
        }
        _run.engine = @(canonical);
        struct sockaddr_un addr = {.sun_family = AF_UNIX};
        NSString *path = [self.directory stringByAppendingPathComponent:@"v1.sock"];
        int fd = -1;
        if (!_run.valid || ![_run.engine.lastPathComponent isEqual:@"fexdarwin-run"] ||
            strlcpy(addr.sun_path, path.fileSystemRepresentation, sizeof(addr.sun_path)) >= sizeof(addr.sun_path) ||
            (fd = socket(AF_UNIX, SOCK_STREAM, 0)) < 0 ||
            bind(fd, (struct sockaddr *)&addr, sizeof(addr))) {
            if (fd >= 0) close(fd);
            [self stop];
            _run.state = OBCameraFailed;
            return NO;
        }
        if (listen(fd, 4)) {
            close(fd);
            unlink(path.fileSystemRepresentation);
            [self stop];
            _run.state = OBCameraFailed;
            return NO;
        }
        _activated = YES;
        OBCameraRun *run = _run;
        run.state = OBCameraWaiting;
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{ [run serve:fd]; });
        return YES;
    }
}

- (void)end:(NSNotification *)notification { [self stop]; }

- (void)stop
{
    @synchronized (self) {
        if (!_run || _run.cancelled) return;
        _run.cancelled = YES;
        if (!_activated) rmdir(_run.directory.fileSystemRepresentation);
    }
}

- (void)dealloc
{
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
    [self stop];
}
@end

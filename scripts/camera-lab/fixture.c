/* Camera v1 integration fixture. No AVFoundation, real devices, or recordings.
 * Run only inside the private test launcher with a dedicated session leader. */
#include <errno.h>
#include <libproc.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
#include <time.h>

static volatile sig_atomic_t done;
static void stop(int sig) { (void)sig; done = 1; }

/* A guest can see a socket path. It cannot join another Darwin login session.
 * Check the connecting process using its kernel audit token as well as its PID. */
static int authorized(int fd, pid_t leader, const char *engine)
{
    audit_token_t token;
    socklen_t len = sizeof(token);
    char path[PROC_PIDPATHINFO_MAXSIZE];
    uid_t uid;
    gid_t gid;
    pid_t peer;

    if (getpeereid(fd, &uid, &gid) || uid != getuid() ||
        getsockopt(fd, SOL_LOCAL, LOCAL_PEERTOKEN, &token, &len) || len != sizeof(token)) return 0;
    len = sizeof(peer);
    if (getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &peer, &len) || len != sizeof(peer) ||
        peer <= 0 || getsid(peer) != leader || getsid(leader) != leader) return 0;
    return proc_pidpath_audittoken(&token, path, sizeof(path)) > 0 && !strcmp(path, engine);
}

static int respond(int fd, unsigned char op, const void *data, uint32_t length)
{
    unsigned char reply[12] = {'O','C','A','M',1,op,0,0};
    const unsigned char *p = data;
    memcpy(reply + 8, &length, sizeof(length));
    if (send(fd, reply, sizeof(reply), 0) != sizeof(reply)) return 0;
    while (length)
    {
        ssize_t n = send(fd, p, length > 32768 ? 32768 : length, 0);
        if (n <= 0) return 0;
        length -= n;
        p += n;
    }
    return 1;
}

static int request(int fd)
{
    unsigned char req[8];
    if (recv(fd, req, sizeof(req), MSG_WAITALL) != sizeof(req) ||
        memcmp(req, "OCAM\1", 5) || req[6] || req[7]) return 0;
    return req[5];
}

static int frame(int fd, const char *mode)
{
    static unsigned char pixels[480][640][3];
    static unsigned char tick;

    if (!strcmp(mode, "stall")) { sleep(4); return 0; }
    if (!strcmp(mode, "bad-size")) return respond(fd, 'F', pixels, 1);
    if (!strcmp(mode, "short"))
    {
        unsigned char header[12] = {'O','C','A','M',1,'F',0,0,0,16,14,0};
        send(fd, header, sizeof(header), 0);
        send(fd, pixels, 50, 0);
        return 0;
    }
    usleep(33333);
    ++tick;
    for (int y = 0; y < 480; y++)
        for (int x = 0; x < 640; x++)
        {
            pixels[y][x][0] = tick;
            pixels[y][x][1] = x < 320 ? 17 : 83;
            pixels[y][x][2] = y < 240 ? 53 : 167;
        }
    return respond(fd, 'F', pixels, sizeof(pixels));
}

int main(int argc, char **argv)
{
    struct sockaddr_un addr = {.sun_family = AF_UNIX};
    struct timeval timeout = {.tv_usec = 200000};
    int listener, stream = -1, capturing = 0;
    pid_t leader;
    uint64_t deadline = 0;

    if (argc != 5 || (leader = atoi(argv[2])) <= 1 || getsid(leader) != leader ||
        strlcpy(addr.sun_path, argv[1], sizeof(addr.sun_path)) >= sizeof(addr.sun_path)) return 2;
    umask(077);
    signal(SIGPIPE, SIG_IGN);
    signal(SIGTERM, stop);
    setbuf(stdout, NULL);
    listener = socket(AF_UNIX, SOCK_STREAM, 0);
    if (listener < 0 || bind(listener, (struct sockaddr *)&addr, sizeof(addr)) || listen(listener, 4))
        return 3;
    puts("ready");
    while (!done && getsid(leader) == leader)
    {
        struct pollfd fds[] = {{listener, POLLIN, 0}, {stream, POLLIN, 0}};
        uint64_t now = clock_gettime_nsec_np(CLOCK_MONOTONIC);
        int wait = stream < 0 ? 350 : now >= deadline ? 0 : (int)((deadline - now) / 1000000);
        int n = poll(fds, 2, wait);
        if (n < 0) break;
        if (stream >= 0 && (!n || fds[1].revents || clock_gettime_nsec_np(CLOCK_MONOTONIC) >= deadline))
        {
            if (fds[1].revents && request(stream) == 'F' && authorized(stream, leader, argv[3]))
            {
                if (!capturing) puts("start");
                capturing = 1;
                if (frame(stream, argv[4]))
                {
                    deadline = clock_gettime_nsec_np(CLOCK_MONOTONIC) + 350000000;
                    continue;
                }
            }
            close(stream);
            stream = -1;
            if (capturing) puts("stop");
            capturing = 0;
        }
        if (!(fds[0].revents & POLLIN)) continue;
        int fd = accept(listener, NULL, NULL);
        if (fd < 0) continue;
        if (!authorized(fd, leader, argv[3])) puts("denied");
        else if (!setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof(timeout)) &&
                 !setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, sizeof(timeout)))
        {
            int op = request(fd);
            if (op == 'Q') respond(fd, !strcmp(argv[4], "mismatch") ? '?' : 'Q', NULL, 0);
            if (op == 'S' && strcmp(argv[4], "busy") && stream < 0 && respond(fd, 'S', NULL, 0))
            {
                stream = fd;
                deadline = clock_gettime_nsec_np(CLOCK_MONOTONIC) + 350000000;
                continue;
            }
        }
        close(fd);
    }
    if (capturing) puts("stop");
    if (stream >= 0) close(stream);
    close(listener);
    unlink(addr.sun_path);
    return 0;
}

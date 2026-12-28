/* Linux LP64 ALSA playback ABI smoke test. Requires a 48 kHz S16_LE stereo
 * profile. Run in the guest with a file-backed audio output for testing.
 * cc -O2 -Wall -Wextra -Werror alsa-playback.c -o alsa-playback
 */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <sound/asound.h>

_Static_assert(sizeof(struct snd_pcm_hw_params) == 608, "LP64 hw_params");
_Static_assert(sizeof(struct snd_pcm_sync_ptr) == 136, "LP64 sync_ptr");
_Static_assert(sizeof(struct snd_pcm_status) == 152, "LP64 status");

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL line %d %s errno=%d %s\n", __LINE__, #expr, errno, strerror(errno)); \
    exit(1); \
} } while (0)

static const char playback[] = "/dev/snd/pcmC0D0p";
enum { period = 1024, frames = 8192, rate = 48000 };
static int16_t samples[frames][2];

static void params(struct snd_pcm_hw_params *params, unsigned int hz)
{
    memset(params, 0, sizeof(*params));
    memset(params->masks, 0xff, sizeof(params->masks));
    for (size_t i = 0; i < sizeof(params->intervals) / sizeof(*params->intervals); ++i)
        params->intervals[i].max = UINT32_MAX;
    params->rmask = UINT32_MAX;
    struct snd_mask *access = &params->masks[SNDRV_PCM_HW_PARAM_ACCESS];
    struct snd_mask *format = &params->masks[SNDRV_PCM_HW_PARAM_FORMAT];
    *access = (struct snd_mask){.bits = {1u << SNDRV_PCM_ACCESS_RW_INTERLEAVED}};
    *format = (struct snd_mask){.bits = {1u << SNDRV_PCM_FORMAT_S16_LE}};
    unsigned int spec[][2] = {
        {SNDRV_PCM_HW_PARAM_CHANNELS, 2}, {SNDRV_PCM_HW_PARAM_RATE, hz},
        {SNDRV_PCM_HW_PARAM_PERIOD_SIZE, period}, {SNDRV_PCM_HW_PARAM_BUFFER_SIZE, frames},
    };
    for (size_t i = 0; i < sizeof(spec) / sizeof(*spec); ++i) {
        struct snd_interval *p = &params->intervals[spec[i][0] - SNDRV_PCM_HW_PARAM_FIRST_INTERVAL];
        p->min = p->max = spec[i][1];
        p->integer = 1;
    }
}

static void control(void)
{
    int fd = open("/dev/snd/controlC0", O_RDONLY | O_NONBLOCK);
    CHECK(fd >= 0);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && S_ISCHR(st.st_mode));
    CHECK(major(st.st_rdev) == 116 && minor(st.st_rdev) == 0);
    struct snd_ctl_card_info card;
    CHECK(ioctl(fd, SNDRV_CTL_IOCTL_CARD_INFO, &card) == 0);
    CHECK(card.card == 0 && strcmp((char *)card.id, "Nanami") == 0);
    int number = -1;
    CHECK(ioctl(fd, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &number) == 0 && number == 0);
    struct snd_pcm_info pcm = {.stream = SNDRV_PCM_STREAM_PLAYBACK};
    CHECK(ioctl(fd, SNDRV_CTL_IOCTL_PCM_INFO, &pcm) == 0 && pcm.subdevices_avail == 1);
    pcm.stream = SNDRV_PCM_STREAM_CAPTURE;
    CHECK(ioctl(fd, SNDRV_CTL_IOCTL_PCM_INFO, &pcm) == -1 && errno == ENOENT);
    CHECK(ioctl(fd, SNDRV_CTL_IOCTL_PCM_NEXT_DEVICE, &number) == 0 && number == -1);
    CHECK(close(fd) == 0);
}

static void snapshot(int fd, struct snd_pcm_sync_ptr *p)
{
    *p = (struct snd_pcm_sync_ptr) {
        .flags = SNDRV_PCM_SYNC_PTR_HWSYNC | SNDRV_PCM_SYNC_PTR_APPL | SNDRV_PCM_SYNC_PTR_AVAIL_MIN,
    };
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, p) == 0);
}

static void transfer(int fd, size_t count)
{
    size_t off = 0;
    while (off != count) {
        struct snd_xferi x = {.buf = samples + off, .frames = count - off};
        CHECK(ioctl(fd, SNDRV_PCM_IOCTL_WRITEI_FRAMES, &x) == 0);
        CHECK(x.result > 0 && (size_t)x.result <= count - off);
        off += x.result;
    }
}

static int64_t ns(void)
{
    struct timespec ts;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void mapped_playback(struct snd_pcm_sw_params sw)
{
    int fd = open(playback, O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    struct snd_pcm_hw_params hw;
    params(&hw, rate);
    hw.masks[SNDRV_PCM_HW_PARAM_ACCESS].bits[0] = 1u << SNDRV_PCM_ACCESS_MMAP_INTERLEAVED;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_HW_PARAMS, &hw) == 0);
    CHECK(hw.info & SNDRV_PCM_INFO_MMAP_VALID);
    struct snd_pcm_channel_info channel = {.channel = 1};
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_CHANNEL_INFO, &channel) == 0);
    CHECK(channel.offset == 0 && channel.first == 16 && channel.step == 32);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SW_PARAMS, &sw) == 0);
    const size_t size = sizeof(samples);
    int16_t (*ring)[2] = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(ring != MAP_FAILED);
    for (int i = 0; i < frames; ++i) CHECK(!ring[i][0] && !ring[i][1]);
    memcpy(ring, samples, size);
    CHECK(munmap(ring, size) == 0);
    ring = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(ring != MAP_FAILED && !memcmp(ring, samples, size));
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_PREPARE) == 0);
    CHECK(write(fd, samples, 4) == -1 && errno == EBADFD);
    struct snd_pcm_sync_ptr p = {.flags = SNDRV_PCM_SYNC_PTR_AVAIL_MIN};
    p.c.control.appl_ptr = frames + 1;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &p) == -1 && errno == EINVAL);
    unsigned long cursor = frames - 17;
    p.c.control.appl_ptr = cursor;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &p) == 0);
    CHECK(p.s.status.state == SNDRV_PCM_STATE_PREPARED);
    p.c.control.appl_ptr = cursor - 1;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &p) == -1 && errno == EINVAL);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_START) == 0);
    for (int i = 0; i < 3; ++i) {
        struct pollfd waiter = {.fd = fd, .events = POLLOUT};
        CHECK(poll(&waiter, 1, 2500) == 1 && (waiter.revents & POLLOUT));
        for (int j = 0; j < period; ++j) {
            ring[cursor % frames][0] = 768 + j;
            ring[cursor % frames][1] = -384 - i;
            ++cursor;
        }
        p.c.control.appl_ptr = cursor;
        CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &p) == 0);
        CHECK(p.c.control.appl_ptr == cursor && p.s.status.state == SNDRV_PCM_STATE_RUNNING);
    }
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_DRAIN) == 0);
    snapshot(fd, &p);
    CHECK(p.s.status.state == SNDRV_PCM_STATE_SETUP && p.s.status.hw_ptr == cursor);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_HW_FREE) == 0 && close(fd) == 0);
    /* An old alias must not let a former client write a new owner's ring. */
    fd = open(playback, O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0 && ioctl(fd, SNDRV_PCM_IOCTL_HW_PARAMS, &hw) == 0);
    int16_t (*next)[2] = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(next != MAP_FAILED && !next[0][0]);
    ring[0][0] = 42;
    CHECK(!next[0][0]);
    CHECK(munmap(ring, size) == 0 && munmap(next, size) == 0);
    CHECK(close(fd) == 0);
    printf("ALSA mmap PASS frames=%lu\n", cursor);
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    control();
    puts("ALSA control PASS");
    int fd = open(playback, O_WRONLY | O_NONBLOCK | O_CLOEXEC);
    CHECK(fd >= 0);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && S_ISCHR(st.st_mode));
    CHECK(major(st.st_rdev) == 116 && minor(st.st_rdev) == 16);
    struct statx sx;
    CHECK(statx(AT_FDCWD, playback, 0, STATX_BASIC_STATS, &sx) == 0);
    CHECK(sx.stx_rdev_major == 116 && sx.stx_rdev_minor == 16);
    int alias = dup(fd);
    CHECK(alias >= 0 && close(fd) == 0);
    fd = alias;
    CHECK(open(playback, O_WRONLY | O_NONBLOCK) == -1 && errno == EBUSY);
    struct snd_pcm_hw_params hw;
    params(&hw, 0);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_HW_REFINE, &hw) == -1 && errno == EINVAL);
    params(&hw, rate);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_HW_REFINE, &hw) == 0);
    CHECK(hw.rate_num == rate && hw.rate_den == 1 && hw.msbits == 16);
    CHECK(hw.info & SNDRV_PCM_INFO_INTERLEAVED);
    CHECK(hw.info & SNDRV_PCM_INFO_MMAP);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_HW_PARAMS, &hw) == 0);
    struct snd_pcm_sw_params sw = {
        .tstamp_mode = SNDRV_PCM_TSTAMP_ENABLE, .period_step = 1, .avail_min = period,
        .start_threshold = frames + 1, .stop_threshold = frames,
        .proto = SNDRV_PCM_VERSION, .tstamp_type = SNDRV_PCM_TSTAMP_TYPE_MONOTONIC,
    };
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SW_PARAMS, &sw) == 0);
    CHECK(sw.boundary > frames && sw.boundary % frames == 0);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_PREPARE) == 0);
    /* Distinct L/R data lets a host recording detect dropped or swapped frames. */
    for (int i = 0; i < frames; ++i) {
        samples[i][0] = (i & 255) - 128;
        samples[i][1] = 511 - (i >> 3);
    }
    transfer(fd, frames);
    struct snd_pcm_sync_ptr ptr;
    snapshot(fd, &ptr);
    CHECK(ptr.s.status.state == SNDRV_PCM_STATE_PREPARED);
    CHECK(ptr.s.status.hw_ptr == 0 && ptr.c.control.appl_ptr == frames);
    CHECK(ptr.c.control.avail_min == period);
    CHECK(write(fd, samples, 4) == -1 && errno == EAGAIN);
    struct pollfd waiter = {.fd = fd, .events = POLLOUT};
    CHECK(poll(&waiter, 1, 0) == 0);
    int64_t start = ns();
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_START) == 0);
    CHECK(poll(&waiter, 1, 2500) == 1 && (waiter.revents & POLLOUT));
    snapshot(fd, &ptr);
    CHECK(ptr.s.status.state == SNDRV_PCM_STATE_RUNNING && ptr.s.status.hw_ptr >= period);
    CHECK(ptr.s.status.tstamp.tv_sec || ptr.s.status.tstamp.tv_nsec);
    int timestamps = SNDRV_PCM_TSTAMP_NONE;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_TSTAMP, &timestamps) == 0);
    for (int i = 0; i < 3; ++i) {
        snd_pcm_uframes_t previous = ptr.s.status.hw_ptr;
        ptr.flags = SNDRV_PCM_SYNC_PTR_APPL | SNDRV_PCM_SYNC_PTR_AVAIL_MIN;
        CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &ptr) == 0);
        CHECK(ptr.s.status.state == SNDRV_PCM_STATE_RUNNING);
        CHECK(ptr.s.status.hw_ptr >= previous && ptr.c.control.appl_ptr == frames);
        CHECK(!ptr.s.status.tstamp.tv_sec && !ptr.s.status.tstamp.tv_nsec);
    }
    snd_pcm_uframes_t previous = ptr.s.status.hw_ptr;
    snapshot(fd, &ptr);
    CHECK(ptr.s.status.hw_ptr >= previous);
    CHECK(fcntl(fd, F_SETFL, 0) == 0 && !(fcntl(fd, F_GETFL) & O_NONBLOCK));
    for (int i = 0; i < 32; ++i) transfer(fd, period);
    struct snd_pcm_status status;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_STATUS, &status) == 0);
    CHECK(status.state == SNDRV_PCM_STATE_RUNNING && status.appl_ptr == frames + 32 * period);
    CHECK(status.appl_ptr - status.hw_ptr == (unsigned long)status.delay);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_DRAIN) == 0);
    int64_t elapsed = ns() - start;
    snapshot(fd, &ptr);
    CHECK(ptr.s.status.state == SNDRV_PCM_STATE_SETUP);
    CHECK(ptr.s.status.hw_ptr == frames + 32 * period && ptr.s.status.hw_ptr == ptr.c.control.appl_ptr);
    CHECK(elapsed >= 500000000 && elapsed < 5000000000LL);
    printf("ALSA drain PASS frames=%lu ns=%lld\n", ptr.s.status.hw_ptr, (long long)elapsed);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_PREPARE) == 0);
    CHECK(write(fd, samples, 4 * period) == 4 * period);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_START) == 0);
    ptr.flags = SNDRV_PCM_SYNC_PTR_APPL | SNDRV_PCM_SYNC_PTR_AVAIL_MIN;
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &ptr) == 0);
    usleep(150000);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_SYNC_PTR, &ptr) == 0);
    CHECK(ptr.s.status.state == SNDRV_PCM_STATE_XRUN);
    snapshot(fd, &ptr);
    CHECK(ptr.s.status.state == SNDRV_PCM_STATE_XRUN);
    CHECK(write(fd, samples, 4) == -1 && errno == EPIPE);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_PREPARE) == 0);
    snapshot(fd, &ptr);
    CHECK(ptr.s.status.state == SNDRV_PCM_STATE_PREPARED && ptr.c.control.appl_ptr == 0);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        if (write(fd, samples, 4 * period) != 4 * period) _exit(2);
        _exit(0);
    }
    int code;
    CHECK(waitpid(child, &code, 0) == child && WIFEXITED(code) && WEXITSTATUS(code) == 0);
    snapshot(fd, &ptr);
    CHECK(ptr.c.control.appl_ptr == period);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_DROP) == 0);
    CHECK(ioctl(fd, SNDRV_PCM_IOCTL_HW_FREE) == 0 && close(fd) == 0);
    fd = open(playback, O_WRONLY | O_NONBLOCK);
    CHECK(fd >= 0 && close(fd) == 0);
    mapped_playback(sw);
    control();
    puts("ALSA-PLAYBACK-PASS");
    return 0;
}

// Linux single-plane streaming. All operations run on the camera worker.
// No system utilities or libv4l are required.
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

struct stream {
    int fd;
    struct { void *base; size_t length; } pages[3];
    struct v4l2_buffer used;
    int running, pending;
};

static int call(int fd, unsigned long op, void *arg) {
    int ret;
    do { ret = ioctl(fd, op, arg); } while (ret < 0 && errno == EINTR);
    return ret;
}
void spark_v4l_close(struct stream *s) {
    if (!s) return;
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (s->running) call(s->fd, VIDIOC_STREAMOFF, &type);
    for (int i = 0; i < 3; ++i)
        if (s->pages[i].length) munmap(s->pages[i].base, s->pages[i].length);
    close(s->fd);
    free(s);
}

int spark_v4l_open(const char *path, struct stream **out, uint32_t *layout) {
    *out = NULL;
    int fd = open(path, O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return (errno == EACCES || errno == EPERM) ? 2 : errno == EBUSY ? 3 : 1;
    struct stream *s = calloc(1,sizeof *s);
    if (!s) { close(fd); return 1; }
    s->fd = fd;
    struct v4l2_capability cap = {0};
    int result = 1;
    if (call(fd,VIDIOC_QUERYCAP,&cap) < 0) goto fail;
    uint32_t features = (cap.capabilities & V4L2_CAP_DEVICE_CAPS) ? cap.device_caps : cap.capabilities;
    result = 4;
    if (!(features & V4L2_CAP_VIDEO_CAPTURE) || !(features & V4L2_CAP_STREAMING)) goto fail;
    int type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    struct v4l2_format fmt;
    uint32_t modes[] = { V4L2_PIX_FMT_MJPEG, V4L2_PIX_FMT_YUYV };
    for (int i = 0; i < 2; ++i) {
        fmt = (struct v4l2_format){.type=type};
        fmt.fmt.pix = (struct v4l2_pix_format){
            .width=1920, .height=1080, .pixelformat=modes[i], .field=V4L2_FIELD_NONE
        };
        if (call(fd, VIDIOC_S_FMT, &fmt) == 0) { if (fmt.fmt.pix.pixelformat == modes[i]) break; }
        else if (errno == EBUSY) {result=3;goto fail;}
        if (i == 1) goto fail;
    }
    if (call(fd, VIDIOC_G_FMT, &fmt)<0) goto fail;
    struct v4l2_pix_format f = fmt.fmt.pix;
    if (f.width<64 || f.height<64 || f.width>4096 || f.height>4096 ||
        f.width*f.height>3840*2160 || (f.pixelformat!=modes[0] && f.pixelformat!=modes[1])) goto fail;
    layout[0]=f.width; layout[1]=f.height; layout[2]=f.bytesperline;
    layout[3]=(f.pixelformat==modes[0]);
    struct v4l2_requestbuffers request = {.count=3,.type=type,.memory=V4L2_MEMORY_MMAP};
    if (call(fd,VIDIOC_REQBUFS,&request)<0) {result=errno==EBUSY?3:1;goto fail;}
    if (!request.count || request.count>3) goto fail;
    for (unsigned i=0; i<request.count; ++i) {
        struct v4l2_buffer b={.type=type,.memory=V4L2_MEMORY_MMAP,.index=i};
        if(call(fd,VIDIOC_QUERYBUF,&b)<0 || !b.length || b.length>24*1024*1024) goto fail;
        void *base=mmap(NULL,b.length,PROT_READ|PROT_WRITE,MAP_SHARED,fd,b.m.offset);
        if(base==MAP_FAILED) goto fail;
        s->pages[i].base=base;
        s->pages[i].length=b.length;
        if(call(fd,VIDIOC_QBUF,&b)<0) goto fail;
    }
    if (call(fd,VIDIOC_STREAMON,&type)<0) goto fail;
    s->running=1;
    *out=s;
    return 0;
fail:
    spark_v4l_close(s);
    return result;
}

// The returned slice is valid only until the next call or close.
int spark_v4l_next(struct stream *s, const uint8_t **data, size_t *len) {
    if (s->pending && call(s->fd,VIDIOC_QBUF,&s->used)<0) return -1;
    s->pending=0;
    struct pollfd p={.fd=s->fd,.events=POLLIN};
    int n=poll(&p,1,50);
    if (!n || (n<0 && errno==EINTR)) return 0;
    if (n<0 || (p.revents&(POLLERR|POLLNVAL|POLLHUP))) return -1;
    s->used=(struct v4l2_buffer){.type=V4L2_BUF_TYPE_VIDEO_CAPTURE,.memory=V4L2_MEMORY_MMAP};
    if (call(s->fd,VIDIOC_DQBUF,&s->used)<0) return errno==EAGAIN?0:-1;
    s->pending=1;
    unsigned i=s->used.index;
    if(i>=3 || !s->used.bytesused || s->used.bytesused>s->pages[i].length) return -1;
    if (s->used.flags&V4L2_BUF_FLAG_ERROR) return 0;
    *data=s->pages[i].base;
    *len=s->used.bytesused;
    return 1;
}

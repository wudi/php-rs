#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif

/* The same libev source and priority range as PECL Ev. */
#define EV_STANDALONE 1
#define EV_API_STATIC 1
#define EV_MULTIPLICITY 1
#define EV_COMPAT3 0
#define EV_MINPRI -2
#define EV_MAXPRI 2
#define EV_VERIFY 0
#define EV_USE_FLOOR 1
#define EV_USE_MONOTONIC 1
#define EV_USE_REALTIME 1
#define EV_USE_NANOSLEEP 1
/* An embed watcher without a callback can still have pending events that PHP
 * inspects or clears. Leave its callback null for libev's automatic sweep. */
#define EV_CB_INVOKE(watcher, revents) do { \
    if ((watcher)->cb) \
        (watcher)->cb(EV_A_ (watcher), (revents)); \
} while (0)
#ifdef __APPLE__
#define EV_USE_KQUEUE 1
#endif
#ifdef __linux__
#define EV_USE_EPOLL 1
#define EV_USE_INOTIFY 1
#define EV_USE_EVENTFD 1
#define EV_USE_SIGNALFD 1
#endif

#include "ev.c"
#include <pthread.h>
#include <stdio.h>
#include <sys/stat.h>
#ifdef __linux__
#include <stdio_ext.h>
#endif

/* The stdio view borrows the watched descriptor just like the PHP stream.
 * Closing the FILE releases its buffer without closing the descriptor. */
extern ssize_t phprs_ev_stdio_read(void *cookie, char *buffer, size_t size);
extern off_t phprs_ev_stdio_seek(void *cookie, off_t offset, int whence);

#if defined(__linux__)
static int stdio_seek(void *cookie, off64_t *offset, int whence)
{
    off_t result = phprs_ev_stdio_seek(cookie, *offset, whence);
    if (result == (off_t)-1)
        return -1;
    *offset = result;
    return 0;
}
#elif defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__DragonFly__)
static int stdio_read(void *cookie, char *buffer, int size)
{
    return (int)phprs_ev_stdio_read(cookie, buffer, (size_t)size);
}

static fpos_t stdio_seek(void *cookie, fpos_t offset, int whence)
{
    return phprs_ev_stdio_seek(cookie, offset, whence);
}
#endif

FILE *phprs_ev_stdio_open(int fd, void *cookie)
{
#if defined(__APPLE__) || defined(__GLIBC__)
    struct stat status;
    /* A cookie FILE uses different read-ahead and seek rules from fdopen.
     * Keep native regular files on libc's descriptor-backed path. */
    if (fstat(fd, &status) == 0 && S_ISREG(status.st_mode))
        return fdopen(fd, "r");
#endif
#if defined(__linux__)
    cookie_io_functions_t functions = {
        .read = phprs_ev_stdio_read,
        .seek = stdio_seek,
    };
    return fopencookie(cookie, "r", functions);
#elif defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__DragonFly__)
    return funopen(cookie, stdio_read, NULL, stdio_seek, NULL);
#else
    return NULL;
#endif
}

void phprs_ev_stdio_close(FILE *file)
{
    /* PHP releases the view without flushing its read buffer back to the fd. */
#if defined(__APPLE__)
    /* Darwin fclose dispatches descriptor close through this ABI member. */
    file->_close = NULL;
#elif defined(__GLIBC__)
    /* glibc treats -1 as detached and still frees the FILE and its buffers. */
    file->_fileno = -1;
#endif
#if defined(__linux__)
    __fpurge(file);
#elif defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__DragonFly__)
    fpurge(file);
#endif
    fclose(file);
}

#ifdef __linux__
void phprs_ev_stdio_init_stream_cast(void *cookie, off_t position,
                                    cookie_read_function_t *read_op,
                                    cookie_seek_function_t *seek_op)
{
    /* On a new cookie FILE this seek reads at most the distance from libc's
     * chosen block boundary. The cookie consumes those bytes, and any
     * read-ahead is owned by the PHP stream, not the FILE. */
    cookie_io_functions_t functions = { .read = read_op, .seek = seek_op };
    FILE *file = fopencookie(cookie, "r", functions);
    if (file != NULL) {
        fseeko(file, position, SEEK_SET);
        __fpurge(file);
        fclose(file);
    }
}
#endif

int phprs_ev_fd_sync(int fd, int data_only)
{
#if defined(__linux__) || defined(__APPLE__)
    if (data_only)
        return fdatasync(fd);
#endif
    return fsync(fd);
}

/* libev's signal registry and native default loop are process-wide. */
static pthread_mutex_t registration_lock = PTHREAD_MUTEX_INITIALIZER;

struct ev_loop *phprs_ev_loop_new(unsigned int flags, int is_default)
{
    pthread_mutex_lock(&registration_lock);
    int native_default = is_default && !ev_default_loop_ptr;
#if EV_CHILD_ENABLE
    native_default = native_default && !signals[SIGCHLD - 1].loop;
#endif
    struct ev_loop *loop = native_default ? ev_default_loop(flags) : ev_loop_new(flags);
    pthread_mutex_unlock(&registration_lock);
    return loop;
}

void phprs_ev_loop_destroy(struct ev_loop *loop)
{
    pthread_mutex_lock(&registration_lock);
    ev_loop_destroy(loop);
    pthread_mutex_unlock(&registration_lock);
}

#define FORWARD(type, name, signature, args) \
    type phprs_ev_##name signature { return ev_##name args; }
#define FORWARD_LOOP(type, name) \
    FORWARD(type, name, (struct ev_loop *loop), (loop))

FORWARD(unsigned int, supported_backends, (void), ())
FORWARD(unsigned int, recommended_backends, (void), ())
FORWARD(unsigned int, embeddable_backends, (void), ())
FORWARD(double, time, (void), ())
FORWARD(void, sleep, (double delay), (delay))
FORWARD_LOOP(unsigned int, backend)
FORWARD_LOOP(unsigned int, depth)
FORWARD_LOOP(unsigned int, iteration)
FORWARD_LOOP(unsigned int, pending_count)
FORWARD_LOOP(double, now)
FORWARD_LOOP(void, now_update)
FORWARD_LOOP(void, suspend)
FORWARD_LOOP(void, resume)
FORWARD_LOOP(void, verify)
FORWARD_LOOP(void, loop_fork)
FORWARD_LOOP(void, invoke_pending)
FORWARD(int, run, (struct ev_loop *loop, int flags), (loop, flags))
FORWARD(void, break, (struct ev_loop *loop, int how), (loop, how))

void phprs_ev_feed_signal(int signal)
{
    if (signal > 0 && signal < EV_NSIG)
        ev_feed_signal(signal);
}

int phprs_ev_signal_limit(void)
{
    return EV_NSIG;
}

void phprs_ev_feed_signal_event(struct ev_loop *loop, int signal)
{
    if (signal > 0 && signal < EV_NSIG)
        ev_feed_signal_event(loop, signal);
}

typedef struct {
    union ev_any_watcher storage;
    struct ev_loop *loop;
    int type;
    int keepalive;
    int unreferenced;
    void (*callback)(void *, int, int);
    double (*reschedule)(void *, double);
    void *context;
} phprs_ev_watcher;

static phprs_ev_watcher *watcher_owner(ev_watcher *watcher)
{
    return watcher->data;
}

static void watcher_callback(struct ev_loop *loop, ev_watcher *watcher, int events)
{
    phprs_ev_watcher *owner = watcher_owner(watcher);
    if (owner->unreferenced && !ev_is_active(watcher)) {
        ev_ref(loop);
        owner->unreferenced = 0;
    }
    if (owner->context)
        owner->callback(owner->context, events, errno);
}

static double watcher_reschedule(ev_periodic *watcher, double now)
{
    phprs_ev_watcher *owner = watcher_owner((ev_watcher *)watcher);
    return owner->context ? owner->reschedule(owner->context, now) : now;
}

phprs_ev_watcher *phprs_ev_watcher_new(struct ev_loop *loop, int type, void *context,
    void (*callback)(void *, int, int), double (*reschedule)(void *, double))
{
    phprs_ev_watcher *owner = calloc(1, sizeof(*owner));
    if (!owner)
        return NULL;
    ev_watcher *watcher = &owner->storage.w;
    ev_init(watcher, watcher_callback);
    watcher->data = owner;
    owner->loop = loop;
    owner->type = type;
    owner->keepalive = 1;
    owner->callback = callback;
    owner->reschedule = reschedule;
    owner->context = context;
    return owner;
}

#define WATCHER_CASE(type, field, operation) \
    case EV_##type: ev_##field##_##operation(owner->loop, &owner->storage.field); break

#define WATCHER_OPERATION(operation) \
    switch (owner->type) { \
        WATCHER_CASE(IO, io, operation); \
        WATCHER_CASE(TIMER, timer, operation); \
        WATCHER_CASE(PERIODIC, periodic, operation); \
        WATCHER_CASE(SIGNAL, signal, operation); \
        WATCHER_CASE(CHILD, child, operation); \
        WATCHER_CASE(STAT, stat, operation); \
        WATCHER_CASE(IDLE, idle, operation); \
        WATCHER_CASE(PREPARE, prepare, operation); \
        WATCHER_CASE(CHECK, check, operation); \
        WATCHER_CASE(EMBED, embed, operation); \
        WATCHER_CASE(FORK, fork, operation); \
    }

static void watcher_ref(phprs_ev_watcher *owner)
{
    if (owner->unreferenced) {
        ev_ref(owner->loop);
        owner->unreferenced = 0;
    }
}

static void watcher_unref(phprs_ev_watcher *owner)
{
    /* PECL adjusts the loop reference even when the watcher is stopped. */
    if (!owner->keepalive && !owner->unreferenced) {
        ev_unref(owner->loop);
        owner->unreferenced = 1;
    }
}

int phprs_ev_watcher_start(phprs_ev_watcher *owner)
{
    /* A failed EvIo::set leaves the descriptor invalid. */
    if (owner->type == EV_IO && owner->storage.io.fd < 0)
        return -4;
    if (owner->type == EV_SIGNAL) {
        int signal = owner->storage.signal.signum;
        if (signal <= 0 || signal >= EV_NSIG)
            return -1;
        pthread_mutex_lock(&registration_lock);
        struct ev_loop *registered = signals[signal - 1].loop;
        if (registered && registered != owner->loop) {
            pthread_mutex_unlock(&registration_lock);
            return 0;
        }
        ev_signal_start(owner->loop, &owner->storage.signal);
        pthread_mutex_unlock(&registration_lock);
    } else if (owner->type == EV_CHILD) {
        pthread_mutex_lock(&registration_lock);
        if (!ev_is_default_loop(owner->loop)) {
            pthread_mutex_unlock(&registration_lock);
            return -2;
        }
        ev_child_start(owner->loop, &owner->storage.child);
        pthread_mutex_unlock(&registration_lock);
    } else if (owner->type == EV_EMBED && owner->storage.embed.other == owner->loop) {
        return -3;
    } else {
        WATCHER_OPERATION(start)
    }
    watcher_unref(owner);
    return 1;
}

void phprs_ev_watcher_stop(phprs_ev_watcher *owner)
{
    watcher_ref(owner);
    if (owner->type == EV_SIGNAL) {
        pthread_mutex_lock(&registration_lock);
        ev_signal_stop(owner->loop, &owner->storage.signal);
        pthread_mutex_unlock(&registration_lock);
    } else {
        WATCHER_OPERATION(stop)
    }
}

void phprs_ev_watcher_destroy(phprs_ev_watcher *owner)
{
    phprs_ev_watcher_stop(owner);
    if (owner->type == EV_STAT)
        free((char *)owner->storage.stat.path);
    free(owner);
}

void phprs_ev_embed_retire(phprs_ev_watcher *owner)
{
    phprs_ev_watcher_stop(owner);
    owner->context = NULL;
    /* libev's fork dispatcher may restart the watcher after its inner run
     * returns. Break the outer run and finish destruction at the Rust boundary. */
    ev_break(owner->loop, EVBREAK_ONE);
}

int phprs_ev_watcher_keepalive(phprs_ev_watcher *owner, int keepalive, int attached)
{
    int previous = owner->keepalive;
    if (previous != keepalive) {
        owner->keepalive = keepalive;
        if (attached) {
            watcher_ref(owner);
            watcher_unref(owner);
        }
    }
    return previous;
}

int phprs_ev_watcher_clear(phprs_ev_watcher *owner)
{
    return ev_clear_pending(owner->loop, &owner->storage.w);
}

void phprs_ev_watcher_feed(phprs_ev_watcher *owner, int events)
{
    ev_feed_event(owner->loop, &owner->storage.w, events);
}

void phprs_ev_watcher_invoke(phprs_ev_watcher *owner, int events)
{
    ev_invoke(owner->loop, &owner->storage.w, events);
}

int phprs_ev_watcher_active(phprs_ev_watcher *owner)
{
    return ev_is_active(&owner->storage.w);
}

int phprs_ev_watcher_pending(phprs_ev_watcher *owner)
{
    return ev_is_pending(&owner->storage.w);
}

int phprs_ev_watcher_priority(phprs_ev_watcher *owner)
{
    return ev_priority(&owner->storage.w);
}

void phprs_ev_watcher_set_priority(phprs_ev_watcher *owner, int priority)
{
    ev_set_priority(&owner->storage.w, priority < EV_MINPRI ? EV_MINPRI
        : priority > EV_MAXPRI ? EV_MAXPRI : priority);
}

void phprs_ev_io_set(phprs_ev_watcher *owner, int fd, int events)
{
    ev_io_set(&owner->storage.io, fd, events);
}

void phprs_ev_timer_set(phprs_ev_watcher *owner, double after, double repeat)
{
    ev_timer_set(&owner->storage.timer, after, repeat);
}

void phprs_ev_timer_again(phprs_ev_watcher *owner)
{
    ev_timer_again(owner->loop, &owner->storage.timer);
    watcher_unref(owner);
}

double phprs_ev_timer_remaining(phprs_ev_watcher *owner)
{
    return ev_timer_remaining(owner->loop, &owner->storage.timer);
}

double phprs_ev_timer_repeat(phprs_ev_watcher *owner)
{
    return owner->storage.timer.repeat;
}

void phprs_ev_timer_set_repeat(phprs_ev_watcher *owner, double repeat)
{
    owner->storage.timer.repeat = repeat;
}

void phprs_ev_periodic_set(phprs_ev_watcher *owner, double offset, double interval, int reschedules)
{
    ev_periodic_set(&owner->storage.periodic, offset, interval,
        reschedules ? watcher_reschedule : NULL);
}

void phprs_ev_periodic_again(phprs_ev_watcher *owner)
{
    ev_periodic_again(owner->loop, &owner->storage.periodic);
    watcher_unref(owner);
}

double phprs_ev_periodic_at(phprs_ev_watcher *owner)
{
    return ev_periodic_at(&owner->storage.periodic);
}

void phprs_ev_signal_set(phprs_ev_watcher *owner, int signal)
{
    ev_signal_set(&owner->storage.signal, signal);
}

void phprs_ev_child_set(phprs_ev_watcher *owner, int pid, int trace)
{
    ev_child_set(&owner->storage.child, pid, trace);
}

int phprs_ev_child_rpid(phprs_ev_watcher *owner)
{
    return owner->storage.child.rpid;
}

int phprs_ev_child_rstatus(phprs_ev_watcher *owner)
{
    return owner->storage.child.rstatus;
}

int phprs_ev_stat_set(phprs_ev_watcher *owner, const char *path, double interval)
{
    char *copy = strdup(path);
    if (!copy)
        return 0;
    free((char *)owner->storage.stat.path);
    ev_stat_set(&owner->storage.stat, copy, interval);
    return 1;
}

#define WATCHER_GETTER(type, name, field, member) \
    type phprs_ev_##name(phprs_ev_watcher *owner) { return owner->storage.field.member; }

WATCHER_GETTER(int, io_events, io, events)
WATCHER_GETTER(int, signal_number, signal, signum)
WATCHER_GETTER(int, child_pid, child, pid)
WATCHER_GETTER(double, stat_interval, stat, interval)
WATCHER_GETTER(double, periodic_offset, periodic, offset)
WATCHER_GETTER(double, periodic_interval, periodic, interval)

void phprs_ev_periodic_set_offset(phprs_ev_watcher *owner, double offset)
{
    owner->storage.periodic.offset = offset;
}

void phprs_ev_periodic_set_interval(phprs_ev_watcher *owner, double interval)
{
    owner->storage.periodic.interval = interval;
}

void phprs_ev_stat_update(phprs_ev_watcher *owner)
{
    ev_stat_stat(owner->loop, &owner->storage.stat);
}

int phprs_ev_stat_get(phprs_ev_watcher *owner, int previous, int64_t *out)
{
    const ev_statdata *stat = previous ? &owner->storage.stat.prev : &owner->storage.stat.attr;
    if (!stat->st_nlink)
        return 0;
    /* PHP 8.5's configure exposes HAVE_ST_BLOCKS. PECL Ev uses -1 for
     * rdev and blksize because PHP does not define HAVE_ST_RDEV or
     * HAVE_ST_BLKSIZE. */
    const int64_t values[] = {
        stat->st_dev, stat->st_ino, stat->st_mode, stat->st_nlink, stat->st_uid,
        stat->st_gid, -1, stat->st_size, stat->st_atime, stat->st_mtime,
        stat->st_ctime, -1, stat->st_blocks
    };
    memcpy(out, values, sizeof(values));
    return 1;
}

void phprs_ev_embed_set(phprs_ev_watcher *owner, struct ev_loop *other, int callback)
{
    ev_embed_set(&owner->storage.embed, other);
    ev_set_cb(&owner->storage.w, callback ? watcher_callback : NULL);
}

void phprs_ev_embed_sweep(phprs_ev_watcher *owner)
{
    ev_embed_sweep(owner->loop, &owner->storage.embed);
}

// Linked only into the dedicated native CLI benchmark. ITIMER_PROF counts
// process CPU time. Use one CPU-bound thread and no application SIGPROF handler.
#include <dlfcn.h>
#include <libproc.h>
#include <limits.h>
#include <mach-o/dyld.h>
#include <mach/mach.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/time.h>
#include <unistd.h>

#define CAPACITY 65536
_Static_assert(ATOMIC_INT_LOCK_FREE == 2 && ATOMIC_POINTER_LOCK_FREE == 2,
               "the signal handler must use lock-free atomics");
static _Atomic unsigned count;
static _Atomic uintptr_t samples[CAPACITY];
static struct rusage_info_v4 initial;
static FILE *output;

static void capture(int sig, siginfo_t *info, void *context) {
    (void)sig;
    (void)info;
    ucontext_t *uc = context;
#if defined(__arm64__)
    uintptr_t pc = arm_thread_state64_get_pc(uc->uc_mcontext->__ss);
#elif defined(__x86_64__)
    uintptr_t pc = uc->uc_mcontext->__ss.__rip;
#else
#error Unsupported profiler target
#endif
    unsigned i = atomic_fetch_add_explicit(&count, 1, memory_order_relaxed);
    if (i < CAPACITY)
        atomic_store_explicit(&samples[i], pc, memory_order_relaxed);
}

static int usage(struct rusage_info_v4 *stats) {
    return proc_pid_rusage(getpid(), RUSAGE_INFO_V4, (rusage_info_t *)stats);
}

static void finish(void) {
    struct itimerval stop = {0};
    setitimer(ITIMER_PROF, &stop, NULL);
    struct rusage_info_v4 end = {0};
    if (usage(&end) != 0)
        return;
    unsigned n = atomic_load(&count);
    fprintf(output, "%d %p %u %llu %llu\n", getpid(), (const void *)_dyld_get_image_header(0),
            n, end.ri_cycles - initial.ri_cycles, end.ri_instructions - initial.ri_instructions);
    for (unsigned i = 0; i < n && i < CAPACITY; i++) {
        uintptr_t pc = atomic_load(&samples[i]);
        Dl_info image = {0};
        dladdr((void *)pc, &image);
        fprintf(output, "%lx\t%lx\t%s\t%s\n", (unsigned long)pc,
                (unsigned long)image.dli_fbase, image.dli_fname ?: "", image.dli_sname ?: "");
    }
    fclose(output);
}

__attribute__((constructor)) static void start(void) {
    const char *fd = getenv("PHPRS_CPU_FD");
    if (!fd)
        return;
    char *end;
    long descriptor = strtol(fd, &end, 10);
    if (*end || descriptor < 3 || descriptor > INT_MAX)
        _exit(125);
    output = fdopen((int)descriptor, "w");
    struct sigaction action = {0};
    action.sa_sigaction = capture;
    action.sa_flags = SA_SIGINFO | SA_RESTART;
    sigemptyset(&action.sa_mask);
    struct itimerval timer = {{0, 1000}, {0, 1000}};
    if (!output || usage(&initial) || atexit(finish) ||
        sigaction(SIGPROF, &action, NULL) || setitimer(ITIMER_PROF, &timer, NULL))
        _exit(125);
}

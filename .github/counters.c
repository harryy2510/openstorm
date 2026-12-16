// Diagnostic only. Keep SDK layouts and availability checks on the C side.
#include <libproc.h>
#include <pthread.h>
#include <pthread/qos.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/resource.h>
#include <sys/qos.h>
#include <time.h>
#include <unistd.h>
#include <errno.h>
#include <string.h>

typedef struct {
    uint64_t ns, cpu, bytes, pages, tid;
    unsigned qos;
    int status;
} Point;

static Point point(void) {
    Point p = {0};
    struct rusage_info_v2 info = {0};
    if (__builtin_available(macOS 10.10, *)) {
        p.qos = qos_class_self();
        p.status = pthread_threadid_np(NULL, &p.tid);
        if (!p.status && proc_pid_rusage(getpid(), RUSAGE_INFO_V2, (rusage_info_t *)&info))
            p.status = errno ? errno : -1;
        p.bytes = info.ri_diskio_bytesread;
        p.pages = info.ri_pageins;
    } else {
        p.status = -2;
    }
    p.cpu = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID);
    p.ns = clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW);
    return p;
}

typedef struct {
    unsigned ordinal, stage;
    Point a, b, c;
} Sample;

static _Thread_local struct {
    unsigned ordinal, count;
    Point initial;
    Sample rows[480];
} trace;

static void print_point(Point p) {
    fprintf(stderr, " %llu,%llu,%llu,%llu,%llu,%u,%d",
            p.ns, p.cpu, p.bytes, p.pages, p.tid, p.qos, p.status);
}

// 0 starts the worker, 1..3 begin metadata/open/read, 4 ends an operation,
// 5 ends the worker. Alternate which side of the operation gets the empty pair.
void find_event(unsigned event) {
    if (event == 0) {
        memset(&trace, 0, sizeof trace);
        trace.initial = point();
        return;
    }
    if (event == 5) {
        Point end = point();
        fprintf(stderr, "io_worker %u %u", trace.ordinal, trace.count);
        print_point(trace.initial);
        print_point(end);
        fprintf(stderr, "\n");
        for (unsigned i = 0; i < trace.count; ++i) {
            Sample *r = &trace.rows[i];
            fprintf(stderr, "io_sample %u %u", r->ordinal, r->stage);
            print_point(r->a);
            print_point(r->b);
            print_point(r->c);
            fprintf(stderr, "\n");
        }
        return;
    }
    if (event == 1) ++trace.ordinal;
    if (trace.ordinal % 16 != 1 || trace.count >= 480) return;
    Sample *r = &trace.rows[trace.count];
    int empty_first = (trace.ordinal / 16) % 2 == 0;
    if (event != 4) {
        r->ordinal = trace.ordinal;
        r->stage = event;
        r->a = point();
        if (empty_first) r->b = point();
    } else {
        if (!empty_first) r->b = point();
        r->c = point();
        ++trace.count;
    }
}

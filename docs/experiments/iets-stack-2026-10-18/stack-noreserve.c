#define _GNU_SOURCE
#include <errno.h>
#include <elf.h>
#include <inttypes.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/ptrace.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

#if !defined(__aarch64__) || !defined(__linux__)
#error "This diagnostic launcher supports Linux aarch64 only"
#endif
#ifndef PTRACE_GET_SYSCALL_INFO
#define PTRACE_GET_SYSCALL_INFO 0x420e
#endif
struct syscall_info {
    uint8_t op, pad[3];
    uint32_t arch;
    uint64_t ip, sp;
    union {
        struct { uint64_t nr, args[6]; } entry;
        struct { int64_t rval; uint8_t is_error; } exit;
    };
};
struct arm64_regs { uint64_t x[31], sp, pc, pstate; };
static pid_t child;
static void fatal(const char *what) {
    perror(what);
    if (child > 0) { kill(child, SIGKILL); waitpid(child, NULL, 0); }
    exit(125);
}
static int wait_child(void) {
    int status;
    while (waitpid(child, &status, 0) < 0) if (errno != EINTR) fatal("waitpid");
    return status;
}
static int exit_code(int status) {
    return WIFEXITED(status) ? WEXITSTATUS(status) : 128 + WTERMSIG(status);
}
static void record_stack_mapping(uint64_t base, uint64_t size) {
    char path[64], *line = NULL;
    size_t capacity = 0;
    snprintf(path, sizeof(path), "/proc/%d/smaps", child);
    FILE *f = fopen(path, "r");
    if (!f) fatal("open smaps");
    int selected = 0;
    while (getline(&line, &capacity, f) != -1) {
        unsigned long start, end;
        if (sscanf(line, "%lx-%lx", &start, &end) == 2) {
            selected = start < base + size && end > base;
            if (selected) fprintf(stderr, "STACK_VMA %s", line);
        } else if (selected && (!strncmp(line, "Size:", 5) ||
                   !strncmp(line, "Rss:", 4) || !strncmp(line, "VmFlags:", 8))) {
            fprintf(stderr, "STACK_VMA %s", line);
        }
    }
    free(line);
    fclose(f);
}
int main(int argc, char **argv) {
    int observe = argc > 1 && !strcmp(argv[1], "--observe-only");
    int first = observe ? 2 : 1;
    if (argc <= first) { fprintf(stderr, "usage: %s [--observe-only] EXECUTABLE [ARGS...]\n", argv[0]); return 2; }
    child = fork();
    if (child < 0) fatal("fork");
    if (!child) {
        if (ptrace(PTRACE_TRACEME, 0, 0, 0) < 0) { perror("TRACEME"); _exit(125); }
        raise(SIGSTOP);
        execv(argv[first], &argv[first]);
        perror("execv"); _exit(127);
    }
    int status = wait_child();
    if (!WIFSTOPPED(status)) return exit_code(status);
    if (ptrace(PTRACE_SETOPTIONS, child, 0, PTRACE_O_TRACESYSGOOD | PTRACE_O_EXITKILL) < 0) fatal("SETOPTIONS");
    uint64_t base = 0, size = 0;
    int pending = 0, patched = 0, deliver = 0;
    for (;;) {
        if (ptrace(PTRACE_SYSCALL, child, 0, deliver) < 0) fatal("SYSCALL");
        deliver = 0; status = wait_child();
        if (WIFEXITED(status) || WIFSIGNALED(status)) return exit_code(status);
        if (!WIFSTOPPED(status)) fatal("unexpected child state");
        int sig = WSTOPSIG(status);
        if (sig == SIGTRAP) continue; /* initial successful exec */
        if (sig != (SIGTRAP | 0x80)) { deliver = sig; continue; }
        struct syscall_info info = {0};
        if (ptrace(PTRACE_GET_SYSCALL_INFO, child, sizeof(info), &info) < 0) fatal("GET_SYSCALL_INFO");
        if (info.op == 1) {
            uint64_t *a = info.entry.args;
            /* Only the first anonymous private PROT_NONE mapping for the
             * release's 4 GiB OS-thread stack, including its small guards. */
            if (!size && info.entry.nr == 222 && a[1] > (UINT64_C(4)<<30) &&
                a[1] <= (UINT64_C(4)<<30) + 65536 && a[2] == PROT_NONE &&
                a[3] == (MAP_PRIVATE | MAP_ANONYMOUS) && (int64_t)a[4] == -1) {
                size = a[1]; pending = 1;
                fprintf(stderr, "STACK_MAP bytes=%" PRIu64 " old_flags=0x%" PRIx64 " observe=%d\n", size, a[3], observe);
                if (!observe) {
                    struct arm64_regs regs;
                    struct iovec iov = { .iov_base = &regs, .iov_len = sizeof(regs) };
                    if (ptrace(PTRACE_GETREGSET, child, NT_PRSTATUS, &iov) < 0 || iov.iov_len != sizeof(regs)) fatal("GETREGSET");
                    regs.x[3] |= MAP_NORESERVE;
                    if (ptrace(PTRACE_SETREGSET, child, NT_PRSTATUS, &iov) < 0) fatal("SETREGSET");
                    patched = 1;
                    fprintf(stderr, "STACK_MAP added=MAP_NORESERVE new_flags=0x%" PRIx64 "\n", regs.x[3]);
                }
            } else if (base && info.entry.nr == 226 && a[0] >= base &&
                       a[0] < base + size && a[1] > (UINT64_C(4)<<30) &&
                       a[2] == (PROT_READ | PROT_WRITE)) {
                pending = 2;
                fprintf(stderr, "STACK_MPROTECT guard_prefix_bytes=%" PRIu64 " writable_bytes=%" PRIu64 "\n", a[0] - base, a[1]);
            }
        } else if (info.op == 2 && pending) {
            if (pending == 1) {
                if (info.exit.is_error) fatal("stack mmap failed");
                base = (uint64_t)info.exit.rval;
            } else {
                fprintf(stderr, "STACK_MPROTECT result=%" PRId64 " patched=%d\n", info.exit.rval, patched);
                if (patched && !info.exit.is_error && info.exit.rval == 0) {
                    record_stack_mapping(base, size);
                    if (ptrace(PTRACE_DETACH, child, 0, 0) < 0) fatal("DETACH");
                    fprintf(stderr, "STACK_TRACE detached before evaluator thread creation\n");
                    return exit_code(wait_child());
                }
            }
            pending = 0;
        }
    }
}
